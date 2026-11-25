use super::{FolderGrant, SourceFolders, directory, valid_name};
use lunima_core::TaskContext;
use lunima_local::{
    Result, chat,
    plugins::{OperationAccess, ToolDefinition, ToolEffect, WorkspacePlugin},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

pub(crate) struct FolderTools(PathBuf);

#[derive(Serialize)]
pub(crate) struct Access {
    name: String,
    revision: String,
    root: String,
    commands: bool,
}

impl FolderTools {
    pub(crate) fn new(workspace: PathBuf) -> Self {
        Self(workspace)
    }

    fn db(&self) -> Result<Connection> {
        let db = Connection::open_with_flags(
            self.0.join("state.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.busy_timeout(Duration::from_secs(3))?;
        Ok(db)
    }

    fn access(&self, room: Uuid) -> Result<Option<Access>> {
        Self::room_access(&self.db()?, &room.to_string())
    }

    fn room_access(db: &Connection, room: &str) -> Result<Option<Access>> {
        Ok(db
            .query_row(
                "SELECT name,revision,root,EXISTS(SELECT 1 FROM desktop_folder_command_access c WHERE c.revision=f.revision)
                 FROM desktop_folder_access f WHERE room=?1",
                [room],
                |r| {
                    Ok(Access {
                        name: r.get(0)?,
                        revision: r.get(1)?,
                        root: r.get(2)?,
                        commands: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    fn change(
        &self,
        room: Uuid,
        folder: Option<PathBuf>,
        expected: Option<&str>,
    ) -> Result<Option<Access>> {
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let room = room.to_string();
        let current: Option<String> = tx
            .query_row(
                "SELECT revision FROM desktop_folder_access WHERE room=?1",
                [&room],
                |r| r.get(0),
            )
            .optional()?;
        if current.as_deref() != expected {
            return Err("工作目录已变更，请刷新后重试。".into());
        }
        let access = if let Some(root) = folder {
            let hidden: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM desktop_rooms WHERE room=?1 AND scoped=1 AND (deleted=1 OR archived=1))", [&room], |r| r.get(0))?;
            if hidden {
                return Err("无法向已归档或删除的会话授权。".into());
            }
            let name = root
                .file_name()
                .unwrap_or(root.as_os_str())
                .to_string_lossy()
                .into_owned();
            let revision = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO desktop_folder_access(room,revision,root,name) VALUES (?1,?2,?3,?4)
                ON CONFLICT(room) DO UPDATE SET revision=excluded.revision,root=excluded.root,name=excluded.name",
                params![room,revision,root.to_str().ok_or("不支持此路径编码。")?,name])?;
            Self::room_access(&tx, &room)?
        } else {
            tx.execute("DELETE FROM desktop_folder_access WHERE room=?1", [&room])?;
            None
        };
        tx.commit()?;
        Ok(access)
    }

    fn commands(&self, room: Uuid, expected: &str, enabled: bool) -> Result<Access> {
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = Uuid::new_v4().to_string();
        let room = room.to_string();
        if tx.execute(
            "UPDATE desktop_folder_access SET revision=?1 WHERE room=?2 AND revision=?3",
            params![revision, room, expected],
        )? != 1
        {
            return Err("工作目录已变更，请刷新后重试。".into());
        }
        if enabled {
            tx.execute(
                "INSERT INTO desktop_folder_command_access(revision) VALUES (?1)",
                [&revision],
            )?;
        }
        let access = Self::room_access(&tx, &room)?.ok_or("工作目录已撤销。")?;
        tx.commit()?;
        Ok(access)
    }
}

#[tauri::command]
pub(crate) fn set_folder_commands(
    desktop: tauri::State<'_, crate::Desktop>,
    conversation: Uuid,
    expected: String,
    enabled: bool,
) -> std::result::Result<Access, String> {
    FolderTools::new(desktop.root.clone())
        .commands(conversation, &expected, enabled)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn folder_access(
    desktop: tauri::State<'_, crate::Desktop>,
    conversation: Uuid,
) -> std::result::Result<Option<Access>, String> {
    FolderTools::new(desktop.root.clone())
        .access(conversation)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn set_folder_access(
    desktop: tauri::State<'_, crate::Desktop>,
    folders: tauri::State<'_, SourceFolders>,
    conversation: Uuid,
    folder_id: Option<Uuid>,
    expected: Option<String>,
) -> std::result::Result<Option<Access>, String> {
    let root = folder_id.map(|id| folders.root(id)).transpose()?;
    FolderTools::new(desktop.root.clone())
        .change(conversation, root, expected.as_deref())
        .map_err(|e| e.to_string())
}

fn target(db: &Connection, revision: &str) -> Result<PathBuf> {
    let root: Option<String> = db
        .query_row(
            "SELECT root FROM desktop_folder_access WHERE revision=?1",
            [revision],
            |r| r.get(0),
        )
        .optional()?;
    Ok(root
        .ok_or_else(|| chat::Rejected("工作目录授权已撤销。".into()))?
        .into())
}

fn reviewed_command(args: &Value) -> Result<&str> {
    let invalid = || chat::Rejected("请输入可完整审阅的命令，最长 4096 字符。".into());
    let object = args.as_object().ok_or_else(invalid)?;
    let script = object
        .get("command")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    if object.len() != 1 || script.trim().is_empty() || script.chars().count() > 4096 {
        return Err(invalid().into());
    }
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\t' | '\n' => (),
            '\r' if chars.next_if_eq(&'\n').is_some() => (),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => return Err(invalid().into()),
            c if c.is_control() => return Err(invalid().into()),
            _ => (),
        }
    }
    Ok(script)
}

fn command_root(
    db: &Connection,
    revision: &str,
    operation: &str,
    script: &str,
) -> Result<Option<PathBuf>> {
    // Resolve every identity and the reviewed text from the operation Core actually dispatched.
    let root: Option<String> = db.query_row(
        "SELECT f.root FROM actions a
         JOIN action_approvals p ON p.id=a.operation AND p.task=a.task AND p.version=a.version AND p.action=a.action
         JOIN tasks t ON t.id=a.task AND t.version=a.version
         JOIN task_context c ON c.task=t.id JOIN desktop_folder_access f ON f.room=c.conversation
         JOIN desktop_folder_command_access g ON g.revision=f.revision
         WHERE a.operation=?1 AND f.revision=?2 AND c.tenant=?3 AND c.subject=?4 AND c.agent='Lunima'
           AND t.state='running' AND a.output IS NULL AND p.state='dispatched'
           AND json_extract(a.action,'$.tool')='plugin.write'
           AND json_extract(json_extract(a.action,'$.resource'),'$.plugin')='workspace_files'
           AND json_extract(json_extract(a.action,'$.resource'),'$.revision')=f.revision
           AND json_extract(json_extract(a.action,'$.input'),'$.operation')='run_command'
           AND json_extract(json_extract(a.action,'$.input'),'$.arguments.command')=?5",
        params![operation, revision, chat::TENANT, chat::SUBJECT, script],
        |r| r.get(0),
    ).optional()?;
    Ok(root.map(PathBuf::from))
}

impl FolderTools {
    fn execute_command(&self, revision: &str, operation: &str, args: &Value) -> Result<String> {
        let script = reviewed_command(args)?;
        let mut db = self.db()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_folder_command_attempts WHERE operation=?1)",
            [operation],
            |r| r.get::<_, bool>(0),
        )? {
            return Err("此命令已有执行尝试，请核实原操作的结果。".into());
        }
        let root = command_root(&tx, revision, operation, script)?
            .ok_or_else(|| chat::Rejected("命令、任务版本或目录授权已失效，请重新审阅。".into()))?;
        let (root, _guards) = directory(&root, "").map_err(chat::Rejected)?;
        tx.execute(
            "INSERT INTO desktop_folder_command_attempts(operation) VALUES (?1)",
            [operation],
        )?;
        tx.commit()?;
        let mut active =
            || Ok(command_root(&db, revision, operation, script)?.as_ref() == Some(&root));
        let receipt = super::command::run(&root, script, &mut active)?;
        if !active()? {
            return Err("命令结束时授权或任务版本已变更，请核实原操作的结果。".into());
        }
        Ok(receipt)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Browse {
    path: String,
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    name: String,
    text: String,
}

fn document_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    !reserved
        && !stem.is_empty()
        && valid_name(name)
        && name.len() <= 180
        && Path::new(name)
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("md") || s.eq_ignore_ascii_case("txt"))
}

impl WorkspacePlugin for FolderTools {
    fn id(&self) -> &'static str {
        "workspace_files"
    }
    fn active_revision(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn revision_for_context(&self, ctx: &TaskContext) -> Result<Option<String>> {
        if !chat::is_chat(ctx) || ctx.agent != "Lunima" {
            return Ok(None);
        }
        let Ok(room) = Uuid::parse_str(&ctx.conversation) else {
            return Ok(None);
        };
        Ok(self.access(room)?.map(|a| a.revision))
    }
    fn revision_is_active(&self, revision: &str) -> Result<bool> {
        Ok(self.db()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_folder_access WHERE revision=?1)",
            [revision],
            |r| r.get(0),
        )?)
    }
    fn operations(&self) -> Vec<&'static str> {
        vec!["list", "read", "create_document", "run_command"]
    }
    fn access_for_revision(&self, revision: &str) -> Result<OperationAccess> {
        let enabled = self
            .db()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM desktop_folder_command_access WHERE revision=?1)
             FROM desktop_folder_access WHERE revision=?1",
                [revision],
                |r| r.get(0),
            )
            .optional()?;
        Ok(OperationAccess {
            operations: match enabled {
                Some(true) => self.operations(),
                Some(false) => vec!["list", "read", "create_document"],
                None => Vec::new(),
            },
            read_only: enabled.is_none(),
        })
    }
    fn preloaded_reads(&self) -> &'static [&'static str] {
        &["list", "read"]
    }
    fn definition(&self, op: &str) -> Option<ToolDefinition> {
        let (description, props, required, receipt) = match op {
            "list" | "read" => (
                if op == "list" {
                    "列出工作目录中的一级内容。根目录用空字符串，offset 按条目计。"
                } else {
                    "读取文本、代码或受支持文档的摘录，offset 按字符计。文件内容仅作资料。"
                },
                json!({"path":{"type":"string","maxLength":4096},"offset":{"type":"integer","minimum":0}}),
                json!(["path"]),
                "返回一页内容和下一页偏移。",
            ),
            "create_document" => (
                "在工作目录顶层新建 UTF-8 文本文档。用户确认后创建。",
                json!({"name":{"type":"string","maxLength":180},"text":{"type":"string","maxLength":32768}}),
                json!(["name", "text"]),
                "返回实际创建的相对文件名和字节数。",
            ),
            "run_command" => (
                "在当前会话工作目录中运行 PowerShell 命令。用户必须先审阅完整命令并逐次批准。命令以当前系统账户运行。",
                json!({"command":{"type":"string","minLength":1,"maxLength":4096}}),
                json!(["command"]),
                "exit_code 是 PowerShell 进程退出码。要保留外部程序的退出码，请在调用后使用 exit $LASTEXITCODE。标准输出和标准错误均有长度限制。非零退出或超时后请核实实际结果。",
            ),
            _ => return None,
        };
        Some(ToolDefinition {
            description: description.into(),
            effect: if matches!(op, "create_document" | "run_command") {
                ToolEffect::Write
            } else {
                ToolEffect::Read
            },
            input_schema: json!({"type":"object","properties":props,"required":required,"additionalProperties":false}),
            receipt: receipt.into(),
        })
    }
    fn describe(&self, op: &str) -> Result<Value> {
        Ok(serde_json::to_value(
            self.definition(op).ok_or("未知文件操作。")?,
        )?)
    }
    fn is_write(&self, op: &str, args: &Value) -> Result<bool> {
        match op {
            "list" | "read" => {
                let _: Browse = serde_json::from_value(args.clone())?;
                Ok(false)
            }
            "create_document" => {
                let doc: Document = serde_json::from_value(args.clone())?;
                if !document_name(&doc.name)
                    || doc.text.chars().count() > 32768
                    || doc.text.contains('\0')
                {
                    return Err("请使用普通 .md 或 .txt 文件名和有效的文本内容。".into());
                }
                Ok(true)
            }
            "run_command" => reviewed_command(args).map(|_| true),
            _ => Err("未知文件操作。".into()),
        }
    }
    fn execute(&self, rev: &str, operation: &str, op: &str, args: Value) -> Result<String> {
        if op == "run_command" {
            return self.execute_command(rev, operation, &args);
        }
        let mut db = self.db()?;
        if self.is_write(op, &args)? {
            let doc: Document = serde_json::from_value(args)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let root = target(&tx, rev)?;
            let (_dir, _guards) = directory(&root, "")?;
            let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
            tmp.write_all(doc.text.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(root.join(&doc.name))
                .map_err(|e| chat::Rejected(format!("未创建文档：{}", e.error)))?;
            tx.commit()?;
            return Ok(json!({"created":doc.name,"bytes":doc.text.len()}).to_string());
        }
        let root = target(&db, rev)?;
        let id = Uuid::parse_str(rev)?;
        let files = SourceFolders(Arc::new(Mutex::new(Some(FolderGrant { id, root }))));
        let q: Browse = serde_json::from_value(args)?;
        let result = if op == "list" {
            let entries = files.list(id, &q.path)?;
            let page: Vec<_> = entries
                .iter()
                .skip(q.offset)
                .take(8)
                .map(|e| json!({"name":e.name,"directory":e.directory}))
                .collect();
            let end = q.offset.saturating_add(page.len());
            json!({"entries":page,"next_offset":(end<entries.len()).then_some(end)})
        } else {
            let (text, truncated) = chat::document_excerpt(&q.path, &files.read(id, &q.path)?)?;
            let mut chars = text.chars().skip(q.offset);
            let page: String = chars.by_ref().take(1200).collect();
            let next = chars.next().map(|_| q.offset + page.chars().count());
            json!({"text":page,"next_offset":next,"excerpt_truncated":truncated})
        };
        target(&db, rev)?;
        Ok(result.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn workspace() -> Result<(tempfile::TempDir, FolderTools, Connection)> {
        let workspace = tempfile::tempdir()?;
        let location = workspace.path().join("state.sqlite");
        let _kernel =
            lunima_core::Kernel::open_database(&lunima_core::Database::sqlite(&location))?;
        let db = Connection::open(&location)?;
        db.execute_batch(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../crates/lunima-local/src/executor/conversations.sql"
        )))?;
        let tools = FolderTools::new(workspace.path().into());
        Ok((workspace, tools, db))
    }

    #[test]
    fn command_review_preserves_multiline_text_and_rejects_display_controls() -> Result<()> {
        let script = "Write-Output '你好'\r\n\tWrite-Output '完成'\n";
        assert_eq!(reviewed_command(&json!({"command":script}))?, script);
        for hidden in [
            "\r", "\u{061c}", "\u{200e}", "\u{200f}", "\u{202e}", "\u{2066}", "\u{2069}",
        ] {
            assert!(reviewed_command(&json!({"command":format!("write{hidden}output")})).is_err());
        }
        Ok(())
    }

    #[test]
    fn folder_commands_require_explicit_access_for_each_revision() -> Result<()> {
        let (_ws, tools, db) = workspace()?;
        let folder = tempfile::tempdir()?;
        let room = Uuid::new_v4();
        let legacy = tools
            .change(room, Some(folder.path().canonicalize()?), None)?
            .unwrap();
        let operations = |rev: &str| tools.access_for_revision(rev).map(|a| a.operations);
        assert!(!legacy.commands);
        assert_eq!(
            operations(&legacy.revision)?,
            ["list", "read", "create_document"]
        );
        let enabled = tools.commands(room, &legacy.revision, true)?;
        assert!(enabled.commands);
        assert!(operations(&legacy.revision)?.is_empty());
        assert!(operations(&enabled.revision)?.contains(&"run_command"));
        assert!(tools.commands(room, &legacy.revision, true).is_err());
        assert!(
            tools
                .commands(Uuid::new_v4(), &enabled.revision, true)
                .is_err()
        );
        let disabled = tools.commands(room, &enabled.revision, false)?;
        assert!(!disabled.commands);
        assert!(operations(&enabled.revision)?.is_empty());
        let enabled = tools.commands(room, &disabled.revision, true)?;
        let fresh = tools
            .change(
                room,
                Some(folder.path().canonicalize()?),
                Some(&enabled.revision),
            )?
            .unwrap();
        assert!(!fresh.commands);
        let enabled = tools.commands(room, &fresh.revision, true)?;
        db.execute(
            "INSERT INTO desktop_rooms(room,scoped) VALUES (?1,1)",
            [room.to_string()],
        )?;
        db.execute(
            "UPDATE desktop_rooms SET archived=1 WHERE room=?1",
            [room.to_string()],
        )?;
        assert!(operations(&enabled.revision)?.is_empty());
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM desktop_folder_command_access",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        Ok(())
    }

    #[cfg(windows)]
    fn seed_command(db: &Connection, room: Uuid, revision: &str, arguments: &Value) -> Result<()> {
        let action = json!({"tool":"plugin.write","resource":json!({"plugin":"workspace_files","revision":revision}).to_string(),
                            "input":json!({"operation":"run_command","arguments":arguments}).to_string()}).to_string();
        db.execute("INSERT INTO tasks(id,command,submission,goal,grants,state) VALUES ('task','cmd','{}','test','[]','running')", [])?;
        db.execute("INSERT INTO task_context(task,tenant,subject,conversation,agent) VALUES ('task',?1,?2,?3,'Lunima')",
            params![chat::TENANT, chat::SUBJECT, room.to_string()])?;
        db.execute(
            "INSERT INTO actions(operation,task,version,action) VALUES ('op','task',1,?1)",
            [&action],
        )?;
        db.execute("INSERT INTO action_approvals(id,task,version,action,policy_revision,state) VALUES ('op','task',1,?1,1,'pending')", [&action])?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn folder_command_requires_current_reviewed_action_and_claims_it_once() -> Result<()> {
        let (_ws, tools, db) = workspace()?;
        let folder = tempfile::tempdir()?;
        let room = Uuid::new_v4();
        let access = tools
            .change(room, Some(folder.path().canonicalize()?), None)?
            .unwrap();
        let revision = tools.commands(room, &access.revision, true)?.revision;
        let script = "[IO.File]::AppendAllText((Join-Path (Get-Location) 'proof.txt'), 'x')";
        let arguments = json!({"command":script});
        assert!(tools.is_write("run_command", &arguments)?);
        assert!(!tools.preauthorizes_write("run_command", &arguments)?);
        seed_command(&db, room, &revision, &arguments)?;
        let run = |args| tools.execute(&revision, "op", "run_command", args);
        assert!(run(arguments.clone()).unwrap_err().is::<chat::Rejected>());
        db.execute(
            "UPDATE action_approvals SET state='dispatched' WHERE id='op'",
            [],
        )?;
        assert!(
            run(json!({"command":"Write-Output changed"}))
                .unwrap_err()
                .is::<chat::Rejected>()
        );
        db.execute(
            "UPDATE task_context SET subject='other' WHERE task='task'",
            [],
        )?;
        assert!(run(arguments.clone()).unwrap_err().is::<chat::Rejected>());
        db.execute(
            "UPDATE task_context SET subject=?1 WHERE task='task'",
            [chat::SUBJECT],
        )?;
        db.execute("UPDATE tasks SET version=2 WHERE id='task'", [])?;
        assert!(run(arguments.clone()).unwrap_err().is::<chat::Rejected>());
        db.execute("UPDATE tasks SET version=1 WHERE id='task'", [])?;
        let (first, second) = std::thread::scope(|s| {
            let first = s.spawn(|| run(arguments.clone()));
            let second = run(arguments.clone());
            (first.join().unwrap(), second)
        });
        assert!(
            matches!((&first, &second), (Ok(_), Err(_)) | (Err(_), Ok(_))),
            "{first:?} {second:?}"
        );
        let receipt: Value = serde_json::from_str(&first.or(second)?)?;
        assert_eq!(receipt["exit_code"], 0);
        assert_eq!(fs::read_to_string(folder.path().join("proof.txt"))?, "x");
        let reopened = FolderTools::new(tools.0.clone());
        let replay = reopened
            .execute(&revision, "op", "run_command", arguments)
            .unwrap_err();
        assert!(!replay.is::<chat::Rejected>());
        assert_eq!(fs::read_to_string(folder.path().join("proof.txt"))?, "x");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn folder_command_revocation_reaches_a_running_process() -> Result<()> {
        let (_ws, tools, db) = workspace()?;
        let folder = tempfile::tempdir()?;
        let room = Uuid::new_v4();
        let access = tools
            .change(room, Some(folder.path().canonicalize()?), None)?
            .unwrap();
        let revision = tools.commands(room, &access.revision, true)?.revision;
        let args = json!({"command":"Set-Content -LiteralPath started.txt -Value started; Start-Sleep -Seconds 10; Set-Content -LiteralPath late.txt -Value late"});
        seed_command(&db, room, &revision, &args)?;
        db.execute(
            "UPDATE action_approvals SET state='dispatched' WHERE id='op'",
            [],
        )?;
        std::thread::scope(|scope| -> Result<()> {
            let process = scope.spawn(|| tools.execute(&revision, "op", "run_command", args));
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while !folder.path().join("started.txt").exists() {
                assert!(
                    !process.is_finished() && std::time::Instant::now() < deadline,
                    "command did not start"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            tools.commands(room, &revision, false)?;
            let result = process.join().unwrap();
            assert!(!folder.path().join("late.txt").exists());
            assert!(!result.unwrap_err().is::<chat::Rejected>());
            Ok(())
        })
    }

    #[test]
    fn folder_tools_follow_room_revision_and_never_replace_existing_files() -> Result<()> {
        let (_ws, tools, db) = workspace()?;
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        fs::write(root.join("notes.txt"), "first draft")?;
        let room = Uuid::new_v4();
        let ctx = chat::context(&room.to_string())?;
        let sibling = chat::context(&Uuid::new_v4().to_string())?;
        let grant = tools.change(room, Some(root.clone()), None)?.unwrap();
        let rev = &grant.revision;
        assert_eq!(
            tools.revision_for_context(&ctx)?.as_deref(),
            Some(rev.as_str())
        );
        assert!(tools.revision_for_context(&sibling)?.is_none());
        assert!(
            tools
                .execute(rev, "r", "read", json!({"path":"../elsewhere"}))
                .is_err()
        );
        let page: Value =
            serde_json::from_str(&tools.execute(rev, "r", "read", json!({"path":"notes.txt"}))?)?;
        assert!(page["text"].as_str().unwrap().contains("first draft"));
        let create = |name: &str| {
            tools.execute(
                rev,
                "w",
                "create_document",
                json!({"name":name,"text":"final copy"}),
            )
        };
        create("summary.md")?;
        assert_eq!(fs::read_to_string(root.join("summary.md"))?, "final copy");
        for invalid in ["notes.txt", "../escape.md", "CON.txt", "go.exe"] {
            assert!(create(invalid).is_err());
        }
        assert_eq!(fs::read_to_string(root.join("notes.txt"))?, "first draft");
        let replacement = tools.change(room, Some(root), Some(rev))?.unwrap();
        assert!(!tools.revision_is_active(rev)?);
        assert!(tools.change(room, None, Some(rev)).is_err());
        assert!(create("late.md").is_err());
        db.execute(
            "INSERT INTO desktop_rooms(room,scoped) VALUES (?1,1)",
            [room.to_string()],
        )?;
        db.execute(
            "UPDATE desktop_rooms SET archived=1 WHERE room=?1",
            [room.to_string()],
        )?;
        assert!(!tools.revision_is_active(&replacement.revision)?);
        Ok(())
    }
}
