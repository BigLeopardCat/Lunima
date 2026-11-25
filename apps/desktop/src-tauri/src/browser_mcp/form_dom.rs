use super::{MAX_TEXT, PageText, transport::Session, web_url};
use lunima_local::{Result, chat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use url::Url;
use uuid::Uuid;

const SCRIPT: &str = include_str!("form_dom.js");
const INVALID: &str = "无法核实页面上的静态文本表单及本次提交的全部字段。";
const UNCERTAIN: &str = "未取得可核实的表单提交回执。网页可能已收到请求，Lunima 不会自动重试。";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Field {
    pub(super) name: String,
    pub(super) label: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Form {
    pub(super) action: String,
    pub(super) fields: Vec<Field>,
    #[serde(skip)]
    id: Uuid,
}

pub(super) struct FormReceipt {
    pub(super) page: PageText,
    pub(super) status: u16,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Rejected,
    Uncertain,
    Prepared { form: Form },
    Complete { page: PageText, status: u16 },
}

pub(super) fn inspect(session: &Session, operation_id: &str, page: &Url) -> Result<Form> {
    open(session, operation_id, page, None)
}

pub(super) fn prepare(
    session: &Session,
    operation_id: &str,
    page: &Url,
    values: &BTreeMap<String, String>,
) -> Result<Form> {
    open(session, operation_id, page, Some(values))
}

fn open(
    session: &Session,
    operation_id: &str,
    page: &Url,
    values: Option<&BTreeMap<String, String>>,
) -> Result<Form> {
    if page.fragment().is_some() {
        return Err(chat::Rejected(INVALID.into()).into());
    }
    let id = Uuid::new_v4();
    let mode = if values.is_some() {
        "prepare"
    } else {
        "inspect"
    };
    let reply = run(
        session,
        operation_id,
        json!({"page":page.as_str(),"id":id,"mode":mode,"values":values}),
    )?;
    let Reply::Prepared { mut form } = reply else {
        return Err(chat::Rejected(INVALID.into()).into());
    };
    let mut names = HashSet::new();
    if !same_origin(&form.action, page)
        || form.fields.is_empty()
        || form.fields.len() > 12
        || form.fields.iter().any(|field| {
            field.label.is_empty()
                || field.label.len() > 512
                || field.name.is_empty()
                || field.name.len() > 64
                || !names.insert(field.name.as_str())
        })
        || values.is_some_and(|values| {
            values.len() != names.len() || values.keys().any(|name| !names.contains(name.as_str()))
        })
    {
        return Err(chat::Rejected(INVALID.into()).into());
    }
    form.id = id;
    Ok(form)
}

pub(super) fn submit(
    session: &Session,
    operation_id: &str,
    page: &Url,
    expected: &Form,
    values: &BTreeMap<String, String>,
) -> Result<FormReceipt> {
    let reply = run(
        session,
        operation_id,
        json!({"page":page.as_str(),"id":expected.id,"mode":"submit","values":values,"form":expected}),
    )?;
    match reply {
        Reply::Complete { page, status }
            if (200..300).contains(&status)
                && page.url == expected.action
                && !page.snapshot.trim().is_empty()
                && page.snapshot.chars().count() <= MAX_TEXT =>
        {
            Ok(FormReceipt { page, status })
        }
        Reply::Rejected => Err(chat::Rejected(INVALID.into()).into()),
        _ => Err(UNCERTAIN.into()),
    }
}

fn same_origin(destination: &str, page: &Url) -> bool {
    web_url(destination).is_some_and(|(url, _, _)| {
        url.origin() == page.origin() && url.fragment().is_none() && url.as_str() == destination
    })
}

fn run(session: &Session, operation_id: &str, args: Value) -> Result<Reply> {
    // Encode the complete input as a JSON string literal. Only the fixed host program is executable.
    let data = serde_json::to_string(&args.to_string())?;
    let code = format!("async (page) => ({SCRIPT})(page, JSON.parse({data}))");
    let response = session.run_form(operation_id, code)?;
    let result = response
        .strip_prefix("### Result\n")
        .and_then(|response| response.lines().next())
        .ok_or(UNCERTAIN)?;
    Ok(serde_json::from_str(result).map_err(|_| UNCERTAIN)?)
}
