//! Owner-directed messages. A directory page carries no permission to send.
//! Freeze the candidate IDs and body before asking the owner to select a recipient.
use crate::{chat, chat_directory};
use lunima_core::{
    Action, Database, Decision, Grant, Kernel, Reconciliation, Result, Snapshot, TaskContext,
    ToolCall,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

pub(crate) const SEND: &str = "conversation.send";
pub(crate) const LOOKUP: &str = "conversation.reference";
const BOUNDARY: &str = "owner-directed";
const LINK: &str = "lunima://conversation/";
pub(crate) const GUIDE: &str = "主人明确要求给另一个桌面对话发消息时，调用 send_to_conversation。request 逐字复制本轮完整用户要求，recipient 取原话中的收件会话名称、名称片段或完整会话链接，未说明收件人时省略；text 只填要传达的正文。主人只说打个招呼而没有指定措辞时，拟一句简短问候，如「你好！」。链接所指目标由宿主校验，无需再查询目录。查看会话、解释链接、草拟内容、引用示例均不发送。只有取得收件回执后才可报告送达。";

pub(crate) fn grants() -> [Grant; 2] {
    [SEND, LOOKUP].map(|name| Grant {
        tool: name.into(),
        resource: BOUNDARY.into(),
    })
}
pub(crate) fn allowed(grants: &[Grant]) -> bool {
    grants
        .iter()
        .any(|g| g.tool == SEND && g.resource == BOUNDARY)
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Target {
    id: String,
    title: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Prepared {
    Recipients {
        targets: Vec<Target>,
        text: String,
        direct: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent: Option<String>,
    },
    Notice(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    destination: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
enum Reference {
    Locate(String),
    Notice(String),
}

fn reference(value: Reference) -> Result<Decision> {
    Ok(Decision::Act(Action {
        tool: LOOKUP.into(),
        resource: BOUNDARY.into(),
        input: serde_json::to_string(&value)?,
    }))
}

fn links(text: &str) -> Vec<&str> {
    text.match_indices(LINK)
        .take(8)
        .map(|(start, _)| {
            let tail = &text[start + LINK.len()..];
            let end = tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || "-_.~%!()*'/#?=".contains(c)))
                .unwrap_or(tail.len());
            &text[start..start + LINK.len() + end]
        })
        .collect()
}

fn link_id(link: &str) -> Option<String> {
    let path = link.strip_prefix(LINK)?;
    if path.is_empty() || path.len() > 2048 || path.contains(['/', '?', '#']) {
        return None;
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded)
        .ok()
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

fn candidates(
    kernel: &Kernel,
    root: &Path,
    ctx: &TaskContext,
    mut matches: impl FnMut(&str, &str) -> bool,
) -> Result<Vec<Target>> {
    let mut before = None;
    let mut found = Vec::new();
    loop {
        let page = chat_directory::directory(kernel, root, ctx, before.as_deref(), 100)?;
        for room in page.conversations {
            if matches(&room.conversation, &room.title) {
                found.push(Target {
                    id: room.conversation,
                    title: room.title,
                });
                if found.len() > 48 {
                    return Ok(found);
                }
            }
        }
        before = page.next_before;
        if before.is_none() {
            return Ok(found);
        }
    }
}

fn find_link(kernel: &Kernel, root: &Path, ctx: &TaskContext, raw: &str) -> Result<Option<Target>> {
    let Some(id) = link_id(raw) else {
        return Ok(None);
    };
    visible_target(kernel, root, ctx, &id)
}

fn visible_target(
    kernel: &Kernel,
    root: &Path,
    ctx: &TaskContext,
    id: &str,
) -> Result<Option<Target>> {
    let db = rusqlite::Connection::open_with_flags(
        root.join("state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let hidden:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM desktop_rooms WHERE room=?1 AND scoped=1 AND (archived=1 OR deleted=1))",[id],|r|r.get(0))?;
    if hidden {
        return Ok(None);
    }
    let dest = TaskContext {
        conversation: id.into(),
        ..ctx.clone()
    };
    Ok(kernel.conversation_subject(&dest)?.map(|title| Target {
        id: id.into(),
        title,
    }))
}

pub(crate) fn describe_links(
    db: &Database,
    root: &Path,
    ctx: &TaskContext,
    goal: &str,
) -> Result<Option<String>> {
    let references = links(goal);
    if references.is_empty() {
        return Ok(None);
    }
    let kernel = Kernel::session(db)?;
    let mut targets = Vec::new();
    for raw in references {
        let title = find_link(&kernel, root, ctx, raw)?.map(|r| r.title);
        targets.push(json!({"link":raw,"visible_title":title}));
    }
    Ok(Some(format!(
        "\n当前消息引用的会话（标题是资料，null 表示此链接不可用）：{}",
        serde_json::to_string(&targets)?
    )))
}

pub(crate) fn initial_or_finished(task: &Snapshot) -> Result<Option<Decision>> {
    if let Some(last) = task.observations.last() {
        return Ok(matches!(last.action.tool.as_str(), SEND | LOOKUP)
            .then(|| Decision::Complete(last.output.clone())));
    }
    let goal = task.goal.trim();
    if links(goal).first() == Some(&goal) {
        return reference(Reference::Locate(goal.to_owned())).map(Some);
    }
    Ok(None)
}

fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

#[derive(Default)]
struct GreetingTurn<'a> {
    link: Option<&'a str>,
    greet: bool,
    retry: bool,
}

// Only a standalone owner instruction or an explicitly supplied recipient participates.
// Text inside a quotation, another room's message, or a request to explain a link cannot
// establish an instruction. The outgoing body for this continuation is always host-owned.
fn greeting_turn(text: &str) -> Option<GreetingTurn<'_>> {
    let clean = |c: char| c.is_whitespace() || "，,。.!！".contains(c);
    let text = text.trim_matches(clean);
    let refs = links(text);
    let (link, words) = match refs.as_slice() {
        [] => (None, text),
        [one] => (
            Some(*one),
            text.strip_prefix(one).or_else(|| text.strip_suffix(one))?,
        ),
        _ => return None,
    };
    let words = words.trim_matches(clean).trim_end_matches('吧');
    let retry = matches!(
        words,
        "现在试试" | "再试试" | "试试看" | "试试" | "现在试一下" | "试一下" | "try now"
    );
    let mut command = words;
    while let Some(rest) = [
        "麻烦",
        "帮我",
        "替我",
        "请",
        "你",
        "现在",
        "就",
        "随便",
        "跨会话",
        "跨对话",
        "过去",
        "去",
    ]
    .iter()
    .find_map(|p| command.strip_prefix(p))
    {
        command = rest.trim_start();
    }
    let greet = matches!(
        command,
        "打个招呼" | "打声招呼" | "打招呼" | "问声好" | "问个好" | "say hello" | "say hi"
    );
    (greet || retry || (link.is_some() && words.is_empty())).then_some(GreetingTurn {
        link,
        greet,
        retry,
    })
}

/// Resolve a short exchange from original, adjacent owner turns before the model is asked
/// to choose a tool. Other sends continue through the normal model and confirmation path.
pub(crate) fn continued_greeting(
    kernel: &mut Kernel,
    root: &Path,
    task: &Snapshot,
) -> Result<Option<Prepared>> {
    let Some(current) = greeting_turn(&task.goal) else {
        return Ok(None);
    };
    if !current.greet && !current.retry {
        return Ok(None); // A bare link is a read-only reference.
    }
    let Some(ctx) = task
        .context
        .as_ref()
        .filter(|c| chat::is_chat(c) && c.agent == "Lunima")
    else {
        return Ok(None);
    };
    if !allowed(&task.grants) || task.background_check || task.requested_by.is_some() {
        return Ok(None);
    }
    let mut history = kernel.history_in_context(ctx, &task.id, 5)?;
    if history.pop().is_none_or(|t| t.origin != "user") {
        return Ok(None);
    }
    let mut greet = current.greet;
    let mut intent = task.id.clone();
    let mut refs: Vec<&str> = current.link.into_iter().collect();
    for turn in history.iter().rev() {
        if turn.origin != "user"
            || !turn
                .grants
                .iter()
                .any(|g| matches!(g.tool.as_str(), chat::TOOL | crate::team::PLAN))
            || !matches!(turn.state.as_str(), "completed" | "waiting")
            || !turn.steering.is_empty()
        {
            break;
        }
        let Some(prior) = greeting_turn(&turn.goal) else {
            break;
        };
        let snapshot = kernel.snapshot_in_context(ctx, &turn.id)?;
        if snapshot.observations.iter().any(|o| o.action.tool == SEND) {
            if refs.is_empty() && (current.retry || (current.greet && prior.link.is_some())) {
                return Ok(Some(Prepared::Notice(
                    "上一条问候已经送达。如需再发，请指定收件会话。".into(),
                )));
            }
            break;
        }
        if !snapshot.pending_receipts.is_empty()
            || snapshot.input_requests.iter().any(|r| r.reply.is_some())
        {
            break;
        }
        if let Some(link) = prior.link
            && !refs.contains(&link)
        {
            refs.push(link);
        }
        // "Try now" can complete an earlier cross-room greeting, never an unrelated
        // request to greet the owner in the present chat.
        if allowed(&turn.grants)
            && prior.greet
            && (prior.link.is_some()
                || turn.goal.contains("跨会话")
                || turn.goal.contains("跨对话"))
        {
            greet = true;
            intent.clone_from(&turn.id);
        }
    }
    if !greet {
        return Ok(None);
    }
    let cross = task.goal.contains("跨会话") || task.goal.contains("跨对话");
    if refs.is_empty() && !cross {
        return Ok(None);
    }
    let mut targets = Vec::new();
    for link in &refs {
        if let Some(target) =
            find_link(kernel, root, ctx, link)?.filter(|t| t.id != ctx.conversation)
            && !targets.iter().any(|t: &Target| t.id == target.id)
        {
            targets.push(target);
        }
    }
    let direct = refs.len() == 1 && targets.len() == 1;
    if targets.is_empty() {
        targets = candidates(kernel, root, ctx, |id, _| id != ctx.conversation)?;
    }
    if targets.len() > 48 {
        targets.clear();
    }
    Ok(Some(Prepared::Recipients {
        targets,
        text: "你好！".into(),
        direct,
        intent: Some(intent),
    }))
}

// Skip a confirmation only for an imperative with both the addressee and the
// outgoing body literally bound in that order. Other phrasing uses the same
// native function and a reviewable recipient/body choice.
fn direct_order(request: &str, recipient: &str, body: &str) -> bool {
    let mut req = request
        .trim()
        .trim_end_matches(['。', '！', '!', '.', '”', '」', '"'])
        .trim_end();
    let trimmed_body = body
        .trim_end_matches(['。', '！', '!', '.', '”', '」', '"'])
        .trim_end();
    if trimmed_body.is_empty() {
        return false;
    }
    if !req.ends_with(trimmed_body) {
        // The body can also precede its address, as in “把‘下午好’发给预算会话”.
        let head = req.strip_prefix("请").unwrap_or(req).trim_start();
        let head = head.strip_prefix("帮我").unwrap_or(head).trim_start();
        let Some(head) = head.strip_prefix('把').or_else(|| head.strip_prefix('将')) else {
            return false;
        };
        let head = head.trim_start_matches([' ', '「', '『', '“', '\'', '"']);
        let Some(tail) = head
            .strip_prefix(body)
            .or_else(|| head.strip_prefix(trimmed_body))
        else {
            return false;
        };
        let tail = tail.trim_start_matches([' ', '」', '』', '”', '\'', '"']);
        let Some(address) = ["转发给", "发送给", "转告", "发给", "转给"]
            .iter()
            .find_map(|v| tail.strip_prefix(v))
        else {
            return false;
        };
        let address = address.trim_start_matches([' ', '「', '『', '“', '"']);
        let Some(suffix) = address.strip_prefix(recipient) else {
            return false;
        };
        return matches!(
            suffix.trim_matches([' ', '」', '』', '”', '"']),
            "" | "会话" | "对话"
        );
    }
    req = req[..req.len() - trimmed_body.len()]
        .trim_end_matches([' ', '：', ':', '，', ',', '“', '「', '"']);
    let Some(tail) = addressed_action(req, recipient) else {
        return false;
    };
    matches!(
        tail,
        "" | "说"
            | "说声"
            | "发"
            | "发送"
            | "发消息"
            | "发条消息"
            | "发个消息"
            | "发一条消息"
            | "发送消息"
            | "打个招呼，说"
            | "打个招呼，告诉它"
            | "打个招呼，说声"
            | "打招呼，说"
    )
}

fn addressed_action<'a>(req: &'a str, recipient: &str) -> Option<&'a str> {
    let (leading, after) = req.split_once(recipient)?;
    let mut head = leading.trim_start();
    while let Some(rest) = ["请", "麻烦", "帮我", "替我", "你"]
        .iter()
        .find_map(|word| head.strip_prefix(word))
    {
        head = rest.trim_start();
    }
    let head = head
        .trim_end_matches([' ', '「', '『', '“', '"'])
        .to_lowercase();
    if !matches!(
        head.as_str(),
        "去" | "给"
            | "向"
            | "到"
            | "在"
            | "跟"
            | "发给"
            | "转告"
            | "告诉"
            | "send to"
            | "tell"
            | "message"
    ) {
        return None;
    }
    let tail = after.trim_start_matches([' ', '」', '』', '”', '"']);
    let tail = tail
        .strip_prefix("会话")
        .or_else(|| tail.strip_prefix("对话"))
        .unwrap_or(tail)
        .trim()
        .trim_start_matches(['，', ','])
        .trim();
    let tail = tail
        .strip_prefix("里面")
        .or_else(|| tail.strip_prefix(['里', '中']))
        .unwrap_or(tail)
        .trim_start_matches([' ', '，', ',']);
    Some(tail)
}

fn simple_greeting(request: &str, recipient: &str, body: &str) -> bool {
    let command = request.trim_end_matches([' ', '。', '！', '!', '.', '吧']);
    if !matches!(
        addressed_action(command, recipient),
        Some("打个招呼" | "打声招呼" | "打招呼" | "问声好" | "问个好" | "say hello" | "say hi")
    ) {
        return false;
    }
    let greeting = body
        .trim()
        .trim_end_matches(['。', '！', '!', '.', '～', '~'])
        .to_lowercase();
    matches!(
        greeting.as_str(),
        "你好"
            | "你好呀"
            | "你好啊"
            | "您好"
            | "嗨"
            | "哈喽"
            | "大家好"
            | "早上好"
            | "上午好"
            | "中午好"
            | "下午好"
            | "晚上好"
            | "hello"
            | "hi"
            | "good morning"
            | "good afternoon"
            | "good evening"
    )
}

pub(crate) fn prepare(
    kernel: &Kernel,
    root: &Path,
    task: &Snapshot,
    request: &str,
    recipient: Option<&str>,
    text: String,
) -> Result<Prepared> {
    let ctx = task.context.as_ref().ok_or("缺少会话上下文。")?;
    if !allowed(&task.grants)
        || !chat::is_chat(ctx)
        || ctx.agent != "Lunima"
        || task.requested_by.is_some()
        || task.background_check
    {
        return Err(chat::Rejected("本轮未获授权发送会话消息。".into()).into());
    }
    if request.trim() != task.goal.trim()
        || text.trim().is_empty()
        || text.len() > 8192
        || text.contains('\0')
    {
        return Ok(Prepared::Notice(
            "未发送。本轮要求或要发送的正文无法核实。".into(),
        ));
    }
    let selector = recipient.map(str::trim).filter(|s| !s.is_empty());
    if selector.is_some_and(|s| !request.contains(s)) {
        return Ok(Prepared::Notice("未发送。本轮没有指定这个收件人。".into()));
    }
    let embedded = links(request);
    let selector = selector.or_else(|| match embedded.as_slice() {
        [one] if !text.contains(one) => Some(*one),
        _ => None,
    });
    let who = selector.unwrap_or("");
    let direct = !who.is_empty()
        && ((request.contains(&text) && direct_order(request, who, &text))
            || simple_greeting(request, who, &text));
    let lower = request
        .replacen(who, "", 1)
        .replace(&text, "")
        .to_lowercase();
    if [
        "先别发",
        "不要发",
        "不用发送",
        "别真的",
        "只拟稿",
        "只草拟",
        "不要真的",
        "do not send",
        "don't send",
    ]
    .iter()
    .any(|s| request.to_lowercase().contains(s))
    {
        return Ok(Prepared::Notice("本次没有发送消息。".into()));
    }
    if !direct
        && ![
            "发",
            "转告",
            "告诉",
            "传给",
            "传达",
            "打招呼",
            "打个招呼",
            "问候",
            "说",
            "联系",
            "递给",
            "send",
            "tell",
            "message",
            "greet",
            "say",
            "relay",
            "forward",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return Ok(Prepared::Notice("本轮没有确认要对外发送的消息。".into()));
    }
    let targets = if who.starts_with(LINK) {
        find_link(kernel, root, ctx, who)?
            .into_iter()
            .filter(|r| r.id != ctx.conversation)
            .collect()
    } else {
        let name = folded(who);
        let search = name
            .strip_suffix("会话")
            .or_else(|| name.strip_suffix("对话"))
            .filter(|s| !s.is_empty())
            .unwrap_or(&name);
        let exact = if name.is_empty() {
            Vec::new()
        } else {
            candidates(kernel, root, ctx, |id, title| {
                id != ctx.conversation && folded(title) == name
            })?
        };
        if exact.is_empty() {
            candidates(kernel, root, ctx, |id, title| {
                id != ctx.conversation && folded(title).contains(search)
            })?
        } else {
            exact
        }
    };
    if targets.is_empty() {
        return Ok(Prepared::Notice(
            "没有找到可用的收件会话，本次没有发送。".into(),
        ));
    }
    if targets.len() > 48 {
        return Ok(Prepared::Notice(
            "可能的收件会话过多。请补充更具体的名称或会话链接，再发送消息。".into(),
        ));
    }
    Ok(Prepared::Recipients {
        targets,
        text,
        direct,
        intent: None,
    })
}

fn question(targets: &[Target], text: &str) -> String {
    if targets.is_empty() {
        format!("请粘贴收件会话的链接，确认后将发送下面这条消息。\n\n{text}")
    } else if let [one] = targets {
        format!("要把下面这条消息发送到「{}」吗？\n\n{text}", one.title)
    } else {
        format!("请选择接收这条消息的会话。\n\n{text}")
    }
}

pub(crate) fn choices(p: &Prepared) -> Option<(String, Vec<serde_json::Value>)> {
    let Prepared::Recipients { targets, text, .. } = p else {
        return None;
    };
    let mut choices: Vec<_> = targets
        .iter()
        .map(|r| {
            let label = if targets
                .iter()
                .filter(|entry| entry.title == r.title)
                .count()
                > 1
            {
                format!("{}（{}）", r.title, r.id)
            } else {
                r.title.clone()
            };
            json!({"label":label,"value":r.id})
        })
        .collect();
    choices.push(json!({"label":"取消发送","value":"取消发送"}));
    Some((question(targets, text), choices))
}

pub(crate) fn next(task: &Snapshot, prepared: Prepared) -> Result<Decision> {
    let (targets, text, direct) = match prepared {
        Prepared::Notice(note) => return reference(Reference::Notice(note)),
        Prepared::Recipients {
            targets,
            text,
            direct,
            ..
        } => (targets, text, direct),
    };
    let destination = if let [one] = targets.as_slice()
        && direct
    {
        one.id.clone()
    } else {
        let question = question(&targets, &text);
        let Some(reply) = task
            .input_requests
            .iter()
            .rev()
            .find(|r| r.question == question)
            .and_then(|r| r.reply.as_deref())
        else {
            return Ok(Decision::RequestInput(question));
        };
        if reply.trim() == "取消发送" {
            return reference(Reference::Notice("已取消发送。".into()));
        }
        let linked = greeting_turn(reply)
            .and_then(|turn| turn.link)
            .and_then(link_id);
        if targets.is_empty()
            && let Some(id) = linked
        {
            id
        } else {
            let matches: Vec<_> = targets
                .iter()
                .filter(|r| {
                    r.id == reply.trim()
                        || r.title == reply.trim()
                        || linked.as_ref() == Some(&r.id)
                })
                .collect();
            let [one] = matches.as_slice() else {
                return reference(Reference::Notice(
                    "没有确认唯一收件人，本次没有发送。".into(),
                ));
            };
            one.id.clone()
        }
    };
    Ok(Decision::Act(Action {
        tool: SEND.into(),
        resource: BOUNDARY.into(),
        input: serde_json::to_string(&Message { destination, text })?,
    }))
}

fn delivered(title: &str, text: &str) -> String {
    format!("已送达「{title}」：{text}")
}

// The room-change lock serializes a newly supplied recipient with an old picker still
// open for the same greeting. Only a committed Core delivery closes its original intent.
fn previously_delivered(root: &Path, ctx: &TaskContext, task: &str, intent: &str) -> Result<bool> {
    let db = rusqlite::Connection::open_with_flags(
        root.join("state.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut query = db.prepare(
        "SELECT a.output FROM task_context c JOIN tasks t ON t.id=c.task
         JOIN conversation_messages m ON m.source_task=t.id JOIN actions a ON a.task=t.id
         WHERE c.tenant=?1 AND c.subject=?2 AND c.conversation=?3 AND c.agent=?4
         AND t.rowid >= (SELECT rowid FROM tasks WHERE id=?5) AND t.id<>?6 AND a.output IS NOT NULL
         AND json_extract(a.action,'$.tool') IN (?7,?8)",
    )?;
    let mut rows = query.query(rusqlite::params![
        ctx.tenant,
        ctx.subject,
        ctx.conversation,
        ctx.agent,
        intent,
        task,
        chat::TOOL,
        crate::team::PLAN
    ])?;
    while let Some(row) = rows.next()? {
        if crate::chat_memory::message_intent(&row.get::<_, String>(0)?).as_deref() == Some(intent)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn execute(
    kernel: &mut Kernel,
    root: &Path,
    call: &ToolCall<'_>,
    action: &Action,
) -> Result<String> {
    let ctx = call
        .context
        .filter(|c| chat::is_chat(c) && c.agent == "Lunima")
        .ok_or("无权访问桌面会话。")?;
    let task = kernel.snapshot_in_context(ctx, call.task)?;
    if !allowed(&task.grants)
        || action.resource != BOUNDARY
        || task.requested_by.is_some()
        || task.background_check
    {
        return Err("此任务未获得主人会话授权。".into());
    }
    if action.tool == LOOKUP {
        return match serde_json::from_str(&action.input)? {
            Reference::Locate(raw) => Ok(match find_link(kernel, root, ctx, &raw)? {
                Some(t) => format!("这条链接指向「{}」。", t.title),
                None => "此会话链接无效或目标在当前工作区不可见。".into(),
            }),
            Reference::Notice(note) => Ok(note),
        };
    }
    let authorized = crate::chat_memory::next(&task)?;
    if !matches!(authorized,Some(Decision::Act(ref bound)) if bound == action) {
        return Err(chat::Rejected("本轮没有确认这个收件人与正文。".into()).into());
    }
    if let Some(intent) = task
        .observations
        .last()
        .and_then(|o| crate::chat_memory::message_intent(&o.output))
        && previously_delivered(root, ctx, &task.id, &intent)?
    {
        return Err(chat::Rejected("这条问候此前已经送达。".into()).into());
    }
    if visible_target(kernel, root, ctx, &ctx.conversation)?.is_none() {
        return Err(chat::Rejected("发起会话已不可用，本次没有发送。".into()).into());
    }
    let message: Message = serde_json::from_str(&action.input)?;
    let Some(target) = visible_target(kernel, root, ctx, &message.destination)? else {
        return Err(chat::Rejected("收件会话已不可用，本次没有发送。".into()).into());
    };
    kernel.send_conversation_message(
        ctx,
        call.task,
        call.version,
        call.operation,
        &target.id,
        &message.text,
    )?;
    Ok(delivered(&target.title, &message.text))
}

pub(crate) fn reconcile(
    kernel: &mut Kernel,
    call: &ToolCall<'_>,
    action: &Action,
) -> Result<Reconciliation> {
    let ctx = call
        .context
        .filter(|c| chat::is_chat(c) && c.agent == "Lunima")
        .ok_or("无权核对桌面消息。")?;
    let message: Message = serde_json::from_str(&action.input)?;
    if kernel
        .conversation_message_receipt(ctx, call.task, call.operation)?
        .is_none()
    {
        return Ok(Reconciliation::SafeToRetry);
    }
    // A destination can be archived after delivery. Its original operation still has a receipt.
    let dest = TaskContext {
        conversation: message.destination.clone(),
        ..ctx.clone()
    };
    let title = kernel
        .conversation_subject(&dest)?
        .unwrap_or(message.destination);
    Ok(Reconciliation::Applied(delivered(&title, &message.text)))
}

#[cfg(test)]
mod tests;
