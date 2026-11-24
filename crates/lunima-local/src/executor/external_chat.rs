use crate::{
    chat::{ChatProvider, EXTERNAL_REVISION, EXTERNAL_TENANT_PREFIX, Selection},
    chat_attachments,
};
use lunima_core::{Control, Database, Grant, Kernel, Result, Scheduler, Snapshot, TaskContext};
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

/// An in-process capability for trusted desktop extensions. The local client
/// protocol never accepts callers' external principals or conversation IDs.
#[derive(Clone)]
pub struct ExternalChats {
    database: Database,
    scheduler: Scheduler,
    provider: Arc<dyn ChatProvider>,
    root: PathBuf,
}

impl ExternalChats {
    /// Wake desktop inbox watchers after an extension commits a Core contact decision.
    pub fn inbox_changed(&self) {
        self.scheduler.changed();
    }

    pub(super) fn new(
        database: Database,
        scheduler: Scheduler,
        provider: Arc<dyn ChatProvider>,
        root: PathBuf,
    ) -> Self {
        Self {
            database,
            scheduler,
            provider,
            root,
        }
    }

    pub fn conversation(&self, source: &str, id: Uuid) -> Result<ExternalConversation> {
        if source.is_empty()
            || source.len() > 40
            || !source
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        {
            return Err("invalid external chat source".into());
        }
        Ok(ExternalConversation {
            chats: self.clone(),
            context: TaskContext {
                tenant: format!("{EXTERNAL_TENANT_PREFIX}{source}"),
                subject: id.to_string(),
                conversation: id.to_string(),
                agent: "Lunima".into(),
            },
        })
    }
}

/// A single authenticated external conversation and model-only turn submission.
pub struct ExternalConversation {
    chats: ExternalChats,
    context: TaskContext,
}

impl ExternalConversation {
    pub fn submit(&self, command: &str, text: &str, selection: &Selection) -> Result<String> {
        self.submit_with_attachments(command, text, selection, &[])
    }

    pub fn submit_with_attachments(
        &self,
        command: &str,
        text: &str,
        selection: &Selection,
        attachments: &[String],
    ) -> Result<String> {
        self.submit_with_revision(command, text, selection, attachments, None)
    }

    /// Bind channel settings to this turn while retaining the conversation's history.
    pub fn submit_with_revision(
        &self,
        command: &str,
        text: &str,
        selection: &Selection,
        attachments: &[String],
        revision: Option<&str>,
    ) -> Result<String> {
        if text.trim().is_empty() || text.len() > 24_000 {
            return Err("每条消息限 24,000 UTF-8 字节，且不能为空。".into());
        }
        self.chats.scheduler.health()?;
        self.chats.provider.validate_selection(selection)?;
        let mut grants = vec![selection.grant()?];
        if let Some(revision) = revision {
            grants.push(Grant {
                tool: EXTERNAL_REVISION.into(),
                resource: revision.to_owned(),
            });
        }
        grants.extend(chat_attachments::grants(
            &self.chats.root,
            &self.context,
            attachments,
        )?);
        let mut kernel = Kernel::session(&self.chats.database)?;
        let task = kernel.submit_in_context(&self.context, command, text, &grants)?;
        self.chats.scheduler.wake();
        Ok(task)
    }

    pub fn stage_attachment(
        &self,
        id: Uuid,
        name: &str,
        bytes: &[u8],
    ) -> Result<chat_attachments::AttachmentRef> {
        if !self.chats.provider.supports_attachments() {
            return Err("当前执行器未接入聊天附件。".into());
        }
        chat_attachments::stage_bytes_in_context(&self.chats.root, &self.context, id, name, bytes)
    }

    pub fn snapshot(&self, task: &str) -> Result<Snapshot> {
        Kernel::session(&self.chats.database)?.snapshot_in_context(&self.context, task)
    }

    pub fn submitted_task(&self, command: &str) -> Result<Option<String>> {
        Kernel::session(&self.chats.database)?.submitted_task_in_context(&self.context, command)
    }

    pub fn cancel(&self, command: &str, task: &str) -> Result<()> {
        let mut kernel = Kernel::session(&self.chats.database)?;
        let snapshot = kernel.snapshot_in_context(&self.context, task)?;
        if matches!(snapshot.state.as_str(), "accepted" | "running" | "waiting") {
            kernel.control_in_context(
                &self.context,
                task,
                command,
                snapshot.version,
                Control::Cancel,
            )?;
            self.chats.scheduler.wake();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{Backend, LocalTools, Message};
    use lunima_core::Runtime;
    use std::{
        sync::{Condvar, Mutex},
        time::{Duration, Instant},
    };

    #[derive(Default)]
    struct Echo {
        calls: Mutex<Vec<(String, Vec<String>)>>,
        started: Condvar,
    }

    impl ChatProvider for Echo {
        fn complete(&self, _: &Selection, _: &[Message]) -> Result<String> {
            unreachable!("model requests must carry an external conversation")
        }

        fn complete_in_conversation(
            &self,
            conversation: &str,
            _: &Selection,
            messages: &[Message],
        ) -> Result<String> {
            let input = messages
                .iter()
                .map(|message| message.content.clone())
                .collect::<Vec<_>>();
            let last = input.last().cloned().unwrap();
            let mut calls = self.calls.lock().unwrap();
            calls.push((conversation.into(), input));
            self.started.notify_all();
            if last == "hold first chat" {
                let (observed, _) = self
                    .started
                    .wait_timeout_while(calls, Duration::from_secs(4), |calls| calls.len() < 2)
                    .unwrap();
                if observed.len() < 2 {
                    return Err("independent chat did not overlap".into());
                }
            }
            Ok(format!("reply to {last}"))
        }
    }

    fn completed(chat: &ExternalConversation, id: &str) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let snapshot = chat.snapshot(id)?;
            if snapshot.state == "completed" {
                return Ok(snapshot.artifact.unwrap());
            }
            assert!(
                !matches!(snapshot.state.as_str(), "failed" | "waiting" | "cancelled"),
                "{snapshot:?}"
            );
            assert!(Instant::now() < deadline, "{snapshot:?}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    #[test]
    fn external_turns_use_the_normal_model_and_isolate_history_and_replay() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().to_path_buf();
        let database = Database::sqlite(root.join("state.sqlite"));
        let provider = Arc::new(Echo::default());
        let host = Arc::new(LocalTools {
            backend: Backend::Api(provider.clone()),
            plugins: Default::default(),
            database: database.clone(),
            root: root.clone(),
            receipts: root.join("model-receipts.sqlite"),
            scheduler: Default::default(),
            room_changes: Default::default(),
        });
        let runtime = Runtime::start(&database, host.clone(), host.clone(), 2)?;
        let scheduler = runtime.handle();
        assert!(host.scheduler.set(scheduler.clone()).is_ok());
        let chats = ExternalChats::new(database.clone(), scheduler, provider.clone(), root);
        let left = chats.conversation("qq", Uuid::new_v4())?;
        let right = chats.conversation("qq", Uuid::new_v4())?;
        let selection = Selection {
            profile: Uuid::new_v4().to_string(),
            model: "deterministic".into(),
        };
        let first = left.submit("same-event", "hold first chat", &selection)?;
        assert_eq!(left.submitted_task("same-event")?, Some(first.clone()));
        assert_eq!(
            left.submit("same-event", "hold first chat", &selection)?,
            first
        );
        assert!(
            left.submit("same-event", "tampered replay", &selection)
                .is_err()
        );
        assert_eq!(right.submitted_task("same-event")?, None);
        {
            let (calls, _) = provider
                .started
                .wait_timeout_while(
                    provider.calls.lock().unwrap(),
                    Duration::from_secs(4),
                    |calls| calls.is_empty(),
                )
                .unwrap();
            assert_eq!(calls.len(), 1);
        }
        let isolated = right.submit("same-event", "other chat", &selection)?;
        assert_ne!(first, isolated);
        assert!(left.snapshot(&isolated).is_err());
        assert!(
            super::super::desktop_snapshot(&mut Kernel::session(&database)?, &isolated).is_err()
        );
        assert_eq!(completed(&right, &isolated)?, "reply to other chat");
        assert_eq!(completed(&left, &first)?, "reply to hold first chat");
        let follow = left.submit("second-event", "continue", &selection)?;
        assert_eq!(completed(&left, &follow)?, "reply to continue");
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls.last().unwrap().1,
            ["hold first chat", "reply to hold first chat", "continue"]
        );
        assert!(
            calls
                .iter()
                .any(|(_, messages)| messages == &["other chat"])
        );
        Ok(())
    }
}
