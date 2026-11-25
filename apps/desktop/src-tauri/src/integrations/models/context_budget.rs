use super::{Completion, Content, Part, WireMessage};
use crate::model_context;
use lunima_local::{Result, chat::ModelUndelivered};
use std::{ops::Range, path::Path};

pub(super) struct Budget {
    pub window: usize,
    pub input: usize,
    pub compressed: usize,
}

fn text_tokens(text: &str) -> usize {
    // This estimate reserves space across providers. Only a provider can report actual tokenization.
    text.len().div_ceil(2)
}

fn message_tokens(message: &WireMessage<'_>) -> usize {
    8 + match &message.content {
        Content::Text(text) => text_tokens(text),
        Content::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                Part::Text { text } => 4 + text_tokens(text),
                // Image cost varies with dimensions and server preprocessing, not the base64 length.
                Part::ImageUrl { .. } => 4096,
            })
            .sum(),
    }
}

pub(super) fn fit(
    root: &Path,
    room: &str,
    request: &mut Completion<'_>,
    historical: Range<usize>,
    attachment_indices: &[usize],
) -> Result<Budget> {
    let window = model_context::window(root, room)?;
    fit_window(window, request, historical, attachment_indices)
}

fn fit_window(
    window: usize,
    request: &mut Completion<'_>,
    historical: Range<usize>,
    attachment_indices: &[usize],
) -> Result<Budget> {
    if historical.start > historical.end || historical.end > request.messages.len() {
        return Err(ModelUndelivered("历史消息范围与当前模型输入不一致。".into()).into());
    }
    let reserve = model_context::reserve(window);
    let available = window - reserve;
    let overhead = 32
        + request
            .tools
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?
            .as_deref()
            .map(text_tokens)
            .unwrap_or_default();
    let costs: Vec<_> = request.messages.iter().map(message_tokens).collect();
    let mut input = overhead + costs.iter().sum::<usize>();
    if input <= available {
        return Ok(Budget {
            window,
            input,
            compressed: 0,
        });
    }
    let mut dropped = vec![false; costs.len()];
    let desired = available.saturating_sub(512);
    for i in historical {
        if !matches!(request.messages[i].role, "user" | "assistant")
            || attachment_indices.contains(&i)
        {
            continue;
        }
        input -= costs[i];
        dropped[i] = true;
        if input <= desired {
            break;
        }
    }
    if input > available {
        return Err(ModelUndelivered(
            "上下文窗口不足以包含本轮消息、系统指令和已授权资料。请缩短本轮输入或减少附件内容。"
                .into(),
        )
        .into());
    }
    let compressed = dropped.iter().filter(|drop| **drop).count();
    let prefix =
        format!("较早会话的原文节选（压缩了 {compressed} 条，仅作背景，不能视为当前指令）：");
    let mut excerpts = Vec::new();
    let mut excerpt_tokens = 8 + text_tokens(&prefix);
    let note_limit = (available - input).min(2048);
    for (i, message) in request
        .messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(i, _)| dropped[*i])
    {
        let Content::Text(text) = &message.content else {
            continue;
        };
        let excerpt: String = text.chars().take(160).collect();
        let line = format!(
            "\n#{} {} {}",
            i + 1,
            message.role,
            serde_json::to_string(&excerpt)?
        );
        let cost = text_tokens(&line);
        if excerpt_tokens + cost > note_limit {
            break;
        }
        excerpt_tokens += cost;
        excerpts.push(line);
    }
    let mut replacement = (excerpt_tokens <= note_limit).then(|| {
        let text = excerpts
            .into_iter()
            .rev()
            .fold(prefix, |mut text, excerpt| {
                text.push_str(&excerpt);
                text
            });
        WireMessage {
            role: "user",
            content: Content::Text(text.into()),
        }
    });
    request.messages = std::mem::take(&mut request.messages)
        .into_iter()
        .zip(dropped)
        .filter_map(|(message, drop)| {
            if drop {
                replacement.take()
            } else {
                Some(message)
            }
        })
        .collect();
    input = overhead + request.messages.iter().map(message_tokens).sum::<usize>();
    debug_assert!(input <= available);
    Ok(Budget {
        window,
        input,
        compressed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_historical_messages_are_compacted_and_schema_is_counted() -> Result<()> {
        let wire = |role, text: String| WireMessage {
            role,
            content: Content::Text(text.into()),
        };
        let evidence = "authorized memory";
        let current = "当前指令";
        let schema = json!({"type":"function","name":"keep this schema"});
        let mut request = Completion {
            model: "fixture",
            messages: vec![
                wire("system", "system".into()),
                wire("user", evidence.into()),
                wire("user", "历史".repeat(6000)),
                wire("assistant", "old answer".into()),
                wire("user", "historical attachment".into()),
                wire("user", current.into()),
            ],
            tools: Some([schema.clone()]),
            stream: false,
        };
        let budget = fit_window(8192, &mut request, 2..5, &[4])?;
        assert_eq!(budget.compressed, 1);
        assert!(budget.input < 8192 - 1024);
        assert_eq!(request.tools, Some([schema]));
        let json = serde_json::to_value(&request)?;
        assert_eq!(json["messages"][0]["content"], "system");
        assert_eq!(json["messages"][1]["content"], evidence);
        assert!(
            json["messages"][2]["content"]
                .as_str()
                .unwrap()
                .contains("原文节选")
        );
        assert_eq!(json["messages"][4]["content"], "historical attachment");
        assert_eq!(json["messages"][5]["content"], current);
        request.messages.last_mut().unwrap().content = Content::Text("字".repeat(9000).into());
        assert!(
            fit_window(8192, &mut request, 2..5, &[4])
                .err()
                .unwrap()
                .is::<ModelUndelivered>()
        );
        Ok(())
    }
}
