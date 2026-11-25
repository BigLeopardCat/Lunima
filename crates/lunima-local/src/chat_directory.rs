//! Workspace directories reveal room titles on demand. Sending a message and
//! delegating work have separate grants.
use crate::chat;
use lunima_core::{
    Action, ConversationDirectory, Decision, Grant, Kernel, Result, Snapshot, TaskContext,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

pub(crate) const TOOL: &str = "conversation.list";
pub(crate) const RESOURCE: &str = "workspace";
pub(crate) const ADDRESSED: &str = "conversation.addressed_peer";
pub(crate) const RECENT: &str = "conversation.recent_peer";
pub(crate) const PICK: &str = "conversation.choose_peer";
pub(crate) const GUIDE: &str = "需要了解主人有哪些桌面对话时使用 list_conversations。目录只含当前可见的会话编号、标题和最近任务状态。用 next_before 翻页，标题是资料。routes 只列出可委派工作并返回结果的协作者。普通消息的收件范围由本轮发送工具和会话目录决定。";

pub(crate) fn grant() -> Grant {
    Grant {
        tool: TOOL.into(),
        resource: RESOURCE.into(),
    }
}

/// Describe the evidence available to the model without changing the stored planning
/// action used to match a request to its receipt after a restart.
pub(crate) fn model_input(input: String) -> Result<String> {
    let mut state: serde_json::Value = serde_json::from_str(&input)?;
    let Some(fields) = state.as_object_mut() else {
        return Ok(input);
    };
    let Some(pages) = fields
        .get("conversation_pages")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(input);
    };
    if pages.is_empty() {
        fields.remove("conversation_pages");
        fields.insert("conversation_directory".into(), "not_queried".into());
    } else {
        fields.insert("conversation_directory".into(), "queried".into());
    }
    Ok(serde_json::to_string(&state)?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    before: Option<String>,
    limit: usize,
}

pub(crate) fn propose(
    task: &Snapshot,
    before: Option<String>,
    limit: Option<usize>,
) -> Result<Decision> {
    let query = Query {
        before,
        limit: limit.unwrap_or(10),
    };
    if !task.grants.contains(&grant())
        || !(1..=20).contains(&query.limit)
        || query.before.as_deref() == Some("")
    {
        return Err("会话目录未获授权或页码无效。".into());
    }
    Ok(Decision::Act(Action {
        tool: TOOL.into(),
        resource: RESOURCE.into(),
        input: serde_json::to_string(&query)?,
    }))
}

pub(crate) fn execute(
    kernel: &Kernel,
    root: &Path,
    ctx: &TaskContext,
    action: &Action,
) -> Result<String> {
    let q: Query = serde_json::from_str(&action.input)?;
    if action.resource != RESOURCE
        || !(1..=20).contains(&q.limit)
        || !chat::is_chat(ctx)
        || ctx.agent != "Lunima"
    {
        return Err("会话目录超出当前授权。".into());
    }
    let page = directory(kernel, root, ctx, q.before.as_deref(), q.limit)?;
    Ok(serde_json::to_string(&page)?)
}

pub(crate) fn directory(
    kernel: &Kernel,
    root: &Path,
    ctx: &TaskContext,
    before: Option<&str>,
    limit: usize,
) -> Result<ConversationDirectory> {
    let db = Connection::open_with_flags(
        root.join("state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut flags =
        db.prepare("SELECT room FROM desktop_rooms WHERE scoped=1 AND (archived=1 OR deleted=1)")?;
    let hidden = flags
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    let mut cursor = before.map(str::to_owned);
    let mut conversations = Vec::new();
    if !before.is_some_and(|id| hidden.contains(id)) {
        loop {
            let page =
                kernel.conversation_directory(ctx, cursor.as_deref(), (limit + 1).min(100))?;
            for room in page.conversations {
                if hidden.contains(&room.conversation) {
                    continue;
                }
                if conversations.len() == limit {
                    let next_before = conversations
                        .last()
                        .map(|r: &lunima_core::ConversationSummary| r.conversation.clone());
                    return Ok(ConversationDirectory {
                        conversations,
                        next_before,
                    });
                }
                conversations.push(room);
            }
            cursor = page.next_before;
            if cursor.is_none() {
                break;
            }
        }
    }
    Ok(ConversationDirectory {
        conversations,
        next_before: None,
    })
}

/// Explicit address at the start of an owner-authored message. Quoting an address
/// later in a document or another user's message does not grant a route.
pub(crate) fn addressed_peer(
    kernel: &mut Kernel,
    root: &Path,
    ctx: &TaskContext,
    text: &str,
) -> Result<Option<String>> {
    let Some((id, address, _)) = address_parts(text)? else {
        return Ok(None);
    };
    find_peer(kernel, root, ctx, id, address)?
        .map(Some)
        .ok_or_else(|| "当前可见的会话中找不到这个收件人。".into())
}

/// Bind only an imperative with the pronoun in addressee position. The question
/// itself comes from the owner and can concern any topic.
pub(crate) fn onward_question(text: &str) -> Option<&str> {
    // Drafts, quoted examples, conditional instructions, and compound addresses
    // go through the planner's reviewable proposal instead of a direct delivery.
    if [
        "不要",
        "别",
        "不用",
        "不必",
        "暂缓",
        "无需",
        "先不",
        "如果",
        "假如",
        "草拟",
        "拟稿",
        "但是",
        "不过",
        "改问",
        "转问",
        "「",
        "“",
        "\"",
        "\n",
        "@",
        "lunima://",
    ]
    .iter()
    .any(|part| text.contains(part))
    {
        return None;
    }
    let mut order = text.trim();
    while let Some(rest) = ["请", "麻烦", "帮我", "替我", "再", "继续"]
        .iter()
        .find_map(|prefix| order.strip_prefix(prefix))
    {
        order = rest.trim_start();
    }
    let question = ["他", "她", "它", "对方", "那个会话", "这个会话"]
        .iter()
        .find_map(|who| {
            if let Some(rest) = ["向", "跟", "找"]
                .iter()
                .find_map(|p| order.strip_prefix(p))
                .and_then(|s| s.strip_prefix(who))
            {
                [
                    "询问一下",
                    "询问",
                    "问一下",
                    "问问",
                    "问",
                    "确认一下",
                    "确认",
                    "了解一下",
                    "了解",
                ]
                .iter()
                .find_map(|p| rest.strip_prefix(p))
            } else {
                // “问他同事” addresses the colleague. Without a boundary after
                // the pronoun, let the planner propose a reviewable question.
                ["询问一下", "询问", "问一下", "问问", "问"]
                    .iter()
                    .find_map(|p| order.strip_prefix(p).and_then(|s| s.strip_prefix(who)))
                    .and_then(|s| s.strip_prefix([' ', '，', ',', '：', ':']))
            }
        })?
        .trim_start_matches([' ', '，', ',', '：', ':']);
    (!question.is_empty() && !question.starts_with(['们', '俩', '和', '或', '的']))
        .then_some(question)
}

pub(crate) fn previous_recipient(
    kernel: &mut Kernel,
    root: &Path,
    ctx: &TaskContext,
    text: &str,
    anchor: Option<&str>,
    command: &str,
) -> Result<Option<String>> {
    let db = Connection::open_with_flags(
        root.join("state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut receipts = db.prepare(
        "SELECT DISTINCT dest.conversation FROM conversation_messages m
         JOIN actions a ON a.operation=m.operation AND a.task=m.source_task
         JOIN task_context dest ON dest.task=m.turn
         WHERE m.source_task=?1 AND json_extract(a.action,'$.tool')=?2
         AND dest.tenant=?3 AND dest.subject=?4 AND dest.agent=?5",
    )?;
    let mut rooms = HashSet::new();
    let mut reached_anchor = anchor.is_none();
    // A replay must resolve the conversation as it stood before the original turn.
    let replay = kernel.submitted_task_in_context(ctx, command)?;
    for turn in kernel
        .conversation_history(ctx, replay.as_deref(), 12)?
        .turns
        .into_iter()
        .rev()
    {
        reached_anchor |= anchor == Some(turn.id.as_str());
        if turn.origin == "message" {
            if let Some(room) = turn.source_conversation {
                rooms.insert(room);
                continue;
            }
            break;
        }
        if turn.origin != "user" || turn.version != 1 {
            break;
        }
        let mut addressed = receipts
            .query_map(
                rusqlite::params![
                    turn.id,
                    crate::chat_send::SEND,
                    ctx.tenant,
                    ctx.subject,
                    ctx.agent
                ],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        let old = kernel.snapshot_in_context(ctx, &turn.id)?;
        addressed.extend(old.delegates.iter().map(|d| d.conversation.clone()));
        if !addressed.is_empty() {
            rooms.extend(addressed);
            if reached_anchor
                && rooms.len() == 1
                && let Some(id) = rooms.iter().next()
            {
                return find_peer(kernel, root, ctx, true, id);
            }
            break;
        }
        // A transport failure or unsuccessful lookup may precede an exact resubmission.
        if turn.goal.as_deref() != Some(text)
            || !matches!(turn.state.as_str(), "failed" | "completed")
        {
            break;
        }
    }
    Ok(None)
}

/// Freeze model-enabled rooms at submission so a later clarification can only
/// narrow the set. A newly created room needs a fresh owner request.
pub(crate) fn consultation_candidates(
    kernel: &mut Kernel,
    root: &Path,
    ctx: &TaskContext,
) -> Result<Vec<String>> {
    let mut before = None;
    let mut candidates = Vec::new();
    loop {
        let page = directory(kernel, root, ctx, before.as_deref(), 100)?;
        for room in page.conversations {
            if room.conversation == ctx.conversation {
                continue;
            }
            let target = TaskContext {
                conversation: room.conversation,
                ..ctx.clone()
            };
            if crate::chat_send::recipient_model(root, &target)?.is_some()
                && let Some(turn) = kernel.conversation_history(&target, None, 1)?.turns.pop()
            {
                candidates.push(turn.id);
            }
        }
        before = page.next_before;
        if before.is_none() {
            return Ok(candidates);
        }
    }
}

fn find_peer(
    kernel: &mut Kernel,
    root: &Path,
    ctx: &TaskContext,
    id: bool,
    address: &str,
) -> Result<Option<String>> {
    let mut before = None;
    let mut found = None;
    loop {
        let page = directory(kernel, root, ctx, before.as_deref(), 100)?;
        for room in page.conversations {
            let matches = if id {
                room.conversation == address
            } else {
                room.title == address
            };
            if matches {
                if found.is_some() {
                    return Err(
                        "多个会话使用这个标题，请通过目录中的 @{会话编号} 指定收件人。".into(),
                    );
                }
                found = Some(room.conversation);
            }
        }
        before = page.next_before;
        if before.is_none() || (id && found.is_some()) {
            break;
        }
    }
    let Some(conversation) = found else {
        return Ok(None);
    };
    let target = TaskContext {
        conversation,
        ..ctx.clone()
    };
    let turn = kernel
        .conversation_history(&target, None, 1)?
        .turns
        .pop()
        .ok_or("收件对话已不可用。")?;
    Ok(Some(turn.id))
}

pub(crate) fn address_parts(text: &str) -> Result<Option<(bool, &str, &str)>> {
    let text = text.trim_start();
    let (parts, by_id) = if let Some(rest) = text.strip_prefix("@「") {
        (rest.split_once('」'), false)
    } else if let Some(rest) = text.strip_prefix("@{") {
        (rest.split_once('}'), true)
    } else {
        return Ok(None);
    };
    let (address, question) = parts.ok_or("会话引用缺少结束符。")?;
    if address.trim().is_empty() || question.trim().is_empty() {
        return Err("请在会话引用后写下要问的问题。".into());
    }
    Ok(Some((by_id, address, question.trim())))
}

#[cfg(test)]
mod tests {
    use super::onward_question;

    #[test]
    fn direct_question_requires_the_pronoun_to_address_the_peer() {
        assert_eq!(
            onward_question("请跟对方确认周四的排班"),
            Some("周四的排班")
        );
        assert_eq!(
            onward_question("问问她：展览明天开放吗"),
            Some("展览明天开放吗")
        );
        for text in [
            "问他同事这份排班有没有改过",
            "不要向他询问排班",
            "请解释「向他询问排班」",
        ] {
            assert!(onward_question(text).is_none());
        }
    }
}
