use super::{
    BrowserMcp, MAX_PLANNER_RECEIPT_CHARS, MAX_URL, bounded_page, endpoint_url, form_dom,
    site_origin, transport::Session, web_url, workspace_db,
};
use lunima_local::{
    Result, chat,
    plugins::{ToolDefinition, ToolEffect},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

pub(super) const PREPARE: &str = "prepare_form";
pub(super) const SUBMIT: &str = "submit_form";
const TTL: Duration = Duration::from_secs(10 * 60);
const MAX_SESSIONS: usize = 8;
const MAX_FIELDS: usize = 12;
const MAX_FIELD_BYTES: usize = 2048;
const INACTIVE: &str = "表单授权或任务版本已变更。请在当前会话重新准备。";
const INVALID: &str = "请提供表单地址和实际文本字段。字段总长度限 2048 字节。";
const UNAVAILABLE: &str = "表单草稿已过期、已使用或不属于本次任务。请重新准备。";
const UNCERTAIN: &str = "此表单已有提交尝试，未取得可核实的回执。请核对网站记录。";

type Fields = BTreeMap<String, String>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preparation {
    url: String,
    fields: Fields,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Submission {
    draft_id: Uuid,
    url: String,
    action: String,
    fields: Fields,
}

pub(super) fn definition(op: &str) -> Option<ToolDefinition> {
    let fields = json!({"type":"object","maxProperties":MAX_FIELDS,"propertyNames":{"pattern":"^[A-Za-z][A-Za-z0-9_-]{0,63}$"},"additionalProperties":{"type":"string","minLength":1,"maxLength":MAX_FIELD_BYTES}});
    let url = json!({"type":"string","maxLength":MAX_URL});
    let (description, effect, input_schema, receipt) = match op {
        PREPARE => (
            "在授权站点查看或填写一个静态 POST 表单。fields 传 {} 查看字段名称和标签。填入全部普通文本字段后生成十分钟内可用的草稿。禁止填写账号凭据。",
            ToolEffect::Read,
            json!({"type":"object","properties":{"url":url,"fields":fields},"required":["url","fields"],"additionalProperties":false}),
            "查看时返回字段名和标签；填写时返回 draft_id、来源 url、目标 action 和实际字段 fields，供确认。",
        ),
        SUBMIT => (
            "将 prepare_form 回执中的 draft_id、url、action、fields 原样提交给用户审批。审批后在原页面提交一次。",
            ToolEffect::Write,
            json!({"type":"object","properties":{"draft_id":{"type":"string","format":"uuid"},"url":url,"action":url,"fields":fields},"required":["draft_id","url","action","fields"],"additionalProperties":false}),
            "返回核实过的 HTTP 状态、页面 URL、页面文本和截断标记。网站的业务办理结果以网站记录为准。",
        ),
        _ => return None,
    };
    Some(ToolDefinition {
        description: description.into(),
        effect,
        input_schema,
        receipt: receipt.into(),
    })
}

fn page_url(raw: &str) -> Result<Url> {
    web_url(raw)
        .map(|(url, _, _)| url)
        .filter(|url| url.fragment().is_none() && url.as_str().len() <= MAX_URL)
        .ok_or_else(|| chat::Rejected(INVALID.into()).into())
}

fn check_fields(fields: &Fields) -> Result<()> {
    if fields.len() > MAX_FIELDS
        || fields.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > MAX_FIELD_BYTES
        || fields.iter().any(|(key, value)| {
            key.len() > 64
                || !key.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                || !key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                || value.trim().is_empty()
                || value.chars().any(|c| c != '\n' && c.is_control())
        })
    {
        return Err(chat::Rejected(INVALID.into()).into());
    }
    Ok(())
}

impl Preparation {
    fn parse(args: Value) -> Result<(Url, Fields)> {
        let input: Self =
            serde_json::from_value(args).map_err(|_| chat::Rejected(INVALID.into()))?;
        check_fields(&input.fields)?;
        Ok((page_url(&input.url)?, input.fields))
    }
}

impl Submission {
    fn parse(args: Value) -> Result<Self> {
        let input: Self =
            serde_json::from_value(args).map_err(|_| chat::Rejected(INVALID.into()))?;
        check_fields(&input.fields)?;
        let page = page_url(&input.url)?;
        let action = page_url(&input.action)?;
        if input.fields.is_empty()
            || page.as_str() != input.url
            || action.as_str() != input.action
            || page.origin() != action.origin()
        {
            return Err(chat::Rejected(INVALID.into()).into());
        }
        Ok(input)
    }
}

pub(super) fn is_write(op: &str, args: &Value) -> Result<bool> {
    match op {
        PREPARE => Preparation::parse(args.clone()).map(|_| false),
        SUBMIT => Submission::parse(args.clone()).map(|_| true),
        _ => Err(chat::Rejected(INVALID.into()).into()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    revision: String,
    endpoint: String,
    origin: String,
    task: String,
    version: i64,
}

impl Scope {
    // The local executor uses Core's committed operation ID, never task identifiers from the model.
    fn for_operation(
        db: &Connection,
        revision: &str,
        operation: &str,
        requires_approval: bool,
    ) -> Result<Self> {
        db.query_row(
            "SELECT a.task,a.version,b.endpoint,b.origin FROM actions a JOIN tasks t ON t.id=a.task AND t.version=a.version
             JOIN task_context c ON c.task=t.id JOIN desktop_browser_access b ON b.room=c.conversation
             JOIN desktop_browser_form_access f ON f.revision=b.revision
             WHERE a.operation=?1 AND b.revision=?2 AND t.state='running'
             AND c.tenant=?3 AND c.subject=?4 AND c.agent='Lunima'
             AND (?5=0 OR EXISTS(SELECT 1 FROM action_approvals p WHERE p.id=a.operation
                  AND p.task=a.task AND p.version=a.version AND p.action=a.action AND p.state='dispatched'))",
            params![operation, revision, chat::TENANT, chat::SUBJECT, requires_approval],
            |row| {
                Ok(Self {
                    revision: revision.into(),
                    task: row.get(0)?,
                    version: row.get(1)?,
                    endpoint: row.get(2)?,
                    origin: row.get(3)?,
                })
            },
        ).optional()?.ok_or_else(|| chat::Rejected(INACTIVE.into()).into())
    }

    fn active(&self, db: &Connection) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_browser_form_access f JOIN desktop_browser_access b USING(revision)
             JOIN task_context c ON c.conversation=b.room JOIN tasks t ON t.id=c.task
             WHERE f.revision=?1 AND t.id=?2 AND t.version=?3 AND b.endpoint=?4 AND b.origin=?5
             AND t.state IN ('accepted','running','waiting') AND c.tenant=?6 AND c.subject=?7 AND c.agent='Lunima'
             AND NOT EXISTS(SELECT 1 FROM action_approvals p WHERE p.task=t.id AND p.version=t.version AND p.state='declined'))",
            params![self.revision,self.task,self.version,self.endpoint,self.origin,chat::TENANT,chat::SUBJECT], |row|row.get(0))?)
    }

    fn require_active(&self, db: &Connection) -> Result<()> {
        if !self.active(db)? {
            return Err(chat::Rejected(INACTIVE.into()).into());
        }
        Ok(())
    }
}

struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Draft {
    scope: Scope,
    expires: Instant,
    approved: Submission,
    form: form_dom::Form,
    session: Session,
    _slot: Slot,
}

#[derive(Default)]
struct Pool {
    entries: BTreeMap<Uuid, Draft>,
    monitoring: bool,
}

#[derive(Default)]
pub(super) struct Drafts {
    pool: Arc<Mutex<Pool>>,
    occupied: Arc<AtomicUsize>,
}

impl Drafts {
    fn reserve(&self) -> Result<Slot> {
        self.occupied
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < MAX_SESSIONS).then_some(n + 1)
            })
            .map_err(|_| chat::Rejected("当前浏览器表单已达并发上限，请稍后再试。".into()))?;
        Ok(Slot(self.occupied.clone()))
    }

    fn insert(&self, root: &Path, draft: Draft) -> Result<()> {
        let mut pool = self.pool.lock().map_err(|_| UNAVAILABLE)?;
        if !pool.monitoring {
            let weak = Arc::downgrade(&self.pool);
            let root = root.to_owned();
            thread::Builder::new()
                .name("browser-form-expiry".into())
                .spawn(move || {
                    loop {
                        thread::sleep(Duration::from_secs(3));
                        let Some(shared) = weak.upgrade() else { break };
                        let candidates = {
                            let Ok(mut pool) = shared.lock() else { break };
                            if pool.entries.is_empty() {
                                pool.monitoring = false;
                                break;
                            }
                            pool.entries
                                .iter()
                                .map(|(id, d)| (*id, d.scope.clone(), d.expires))
                                .collect::<Vec<_>>()
                        };
                        let db = workspace_db(&root);
                        for (id, scope, expires) in candidates {
                            if expires <= Instant::now()
                                || !db
                                    .as_ref()
                                    .is_ok_and(|db| scope.active(db).unwrap_or(false))
                            {
                                // Session destruction sends MCP DELETE. Keep network I/O outside the pool lock.
                                let discarded = shared
                                    .lock()
                                    .ok()
                                    .and_then(|mut pool| pool.entries.remove(&id));
                                drop(discarded);
                            }
                        }
                    }
                })?;
            pool.monitoring = true;
        }
        pool.entries.insert(draft.approved.draft_id, draft);
        Ok(())
    }

    fn take(&self, scope: &Scope, request: &Submission) -> Result<Draft> {
        let mut pool = self.pool.lock().map_err(|_| UNAVAILABLE)?;
        let matches = pool.entries.get(&request.draft_id).is_some_and(|d| {
            d.scope == *scope && d.expires > Instant::now() && d.approved == *request
        });
        if !matches {
            return Err(chat::Rejected(UNAVAILABLE.into()).into());
        }
        Ok(pool
            .entries
            .remove(&request.draft_id)
            .expect("checked under the same lock"))
    }
}

fn bounded_preview(value: &impl Serialize) -> Result<String> {
    let out = serde_json::to_string(value)?;
    if out.chars().count() > MAX_PLANNER_RECEIPT_CHARS {
        return Err(chat::Rejected("表单预览过长，无法完整展示给用户。".into()).into());
    }
    Ok(out)
}

impl BrowserMcp {
    pub(super) fn execute_form(
        &self,
        revision: &str,
        operation: &str,
        op: &str,
        args: Value,
    ) -> Result<String> {
        if op == SUBMIT {
            return self.submit_form(revision, operation, Submission::parse(args)?);
        }
        let (url, fields) = Preparation::parse(args)?;
        let scope = Scope::for_operation(&self.db()?, revision, operation, false)?;
        if url.origin().ascii_serialization() != site_origin(&scope.origin)? {
            return Err(chat::Rejected("该网页不属于本会话授权的网站源。".into()).into());
        }
        let slot = self.drafts.reserve()?;
        let session = Session::open(endpoint_url(&scope.endpoint)?)
            .map_err(|e| chat::Rejected(e.to_string()))?;
        scope.require_active(&self.db()?)?;
        if fields.is_empty() {
            let form = form_dom::inspect(&session, operation, &url)?;
            scope.require_active(&self.db()?)?;
            return bounded_preview(
                &json!({"url":url.as_str(),"action":form.action,"fields":form.fields}),
            );
        }
        let form = form_dom::prepare(&session, operation, &url, &fields)?;
        scope.require_active(&self.db()?)?;
        let approved = Submission {
            draft_id: Uuid::new_v4(),
            url: url.to_string(),
            action: form.action.clone(),
            fields,
        };
        let preview = bounded_preview(&approved)?;
        self.drafts.insert(
            &self.root,
            Draft {
                scope,
                expires: Instant::now() + TTL,
                approved,
                form,
                session,
                _slot: slot,
            },
        )?;
        Ok(preview)
    }

    fn submit_form(&self, revision: &str, operation: &str, request: Submission) -> Result<String> {
        let mut db = self.db()?;
        // Order concurrent revoke/cancel and submission at the committed claim, before external I/O.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_browser_form_attempts WHERE operation=?1)",
            [operation],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(UNCERTAIN.into());
        }
        let scope = Scope::for_operation(&tx, revision, operation, true)?;
        let draft = self.drafts.take(&scope, &request)?;
        tx.execute(
            "INSERT INTO desktop_browser_form_attempts(operation,draft) VALUES(?1,?2)",
            params![operation, request.draft_id.to_string()],
        )?;
        tx.commit()?;
        let url = Url::parse(&request.url)?;
        let response = form_dom::submit(
            &draft.session,
            operation,
            &url,
            &draft.form,
            &request.fields,
        )?;
        if !scope.active(&db)? {
            return Err(UNCERTAIN.into());
        }
        let mut page = response.page;
        let extra = format!(",\"status\":{}", response.status).len();
        bounded_page(&mut page, MAX_PLANNER_RECEIPT_CHARS - extra)?;
        Ok(json!({"url":page.url,"snapshot":page.snapshot,"truncated":page.truncated,"status":response.status}).to_string())
    }
}

#[cfg(test)]
mod tests;
