use super::{Kind, Scope, Vault, plugin};
use lunima_local::{
    Result,
    chat::Rejected,
    plugins::{ToolDefinition, ToolEffect, WorkspacePlugin},
};
use lunima_qq_plugin::{
    MediaFileType, Operation, QqClient, QqError, QqReceipt, QqReply, QqTarget, operation,
    operations,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MEDIA: [&str; 4] = [
    "media.staged",
    "media.upload_file",
    "media.upload_markdown_image",
    "media.send_channel_image",
];
const COMPOSE: &str = "message.compose";

pub(crate) struct QqOperations {
    root: PathBuf,
}

impl QqOperations {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FileType {
    Image,
    Video,
    Voice,
    File,
}

#[derive(Deserialize)]
#[serde(tag = "operation", content = "arguments", deny_unknown_fields)]
enum Media {
    #[serde(rename = "media.staged")]
    Staged {},
    #[serde(rename = "media.upload_file")]
    Upload {
        upload_id: Uuid,
        target: QqTarget,
        file_type: FileType,
    },
    #[serde(rename = "media.upload_markdown_image")]
    Markdown { upload_id: Uuid },
    #[serde(rename = "media.send_channel_image")]
    Channel {
        upload_id: Uuid,
        channel_id: String,
        #[serde(default)]
        content: String,
        msg_id: Option<String>,
        event_id: Option<String>,
    },
}

impl Media {
    fn parse(name: &str, arguments: &Value) -> Result<Self> {
        let parsed: Self = serde_json::from_value(json!({"operation":name,"arguments":arguments}))?;
        match &parsed {
            Self::Upload { target, .. }
                if !matches!(target, QqTarget::C2c(_) | QqTarget::Group(_))
                    || !valid_id(target.id()) =>
            {
                return Err("请选择有效的单聊或群聊目标。".into());
            }
            Self::Channel {
                channel_id,
                content,
                msg_id,
                event_id,
                ..
            } if !valid_id(channel_id)
                || content.chars().count() > lunima_qq_plugin::MAX_TEXT_CHARS
                || msg_id.is_some() && event_id.is_some()
                || [msg_id, event_id]
                    .into_iter()
                    .flatten()
                    .any(|id| !valid_id(id)) =>
            {
                return Err("频道消息目标、回复标识或正文无效。".into());
            }
            _ => {}
        }
        Ok(parsed)
    }

    fn execute(self, root: &Path, epoch: &str, client: &QqClient) -> Result<String> {
        let id = match &self {
            Self::Staged {} => {
                let list = plugin::list_uploads(root, epoch)?;
                let ids: Vec<_> = list
                    .as_array()
                    .ok_or("素材列表无效。")?
                    .iter()
                    .filter_map(|file| file["id"].as_str())
                    .collect();
                return Ok(json!({"upload_ids": ids}).to_string());
            }
            Self::Upload { upload_id, .. }
            | Self::Markdown { upload_id }
            | Self::Channel { upload_id, .. } => upload_id,
        };
        let (name, bytes) = plugin::read_upload(root, epoch, &id.to_string())
            .map_err(|e| Rejected(e.to_string()))?;
        let result = match self {
            Self::Upload {
                target, file_type, ..
            } => {
                let file_type = match file_type {
                    FileType::Image => MediaFileType::Image,
                    FileType::Video => MediaFileType::Video,
                    FileType::Voice => MediaFileType::Voice,
                    FileType::File => MediaFileType::File,
                };
                client.upload_chunked(&target, file_type, &name, Cursor::new(bytes))
            }
            Self::Markdown { .. } => client.upload_markdown_image(&name, bytes),
            Self::Channel {
                channel_id,
                content,
                msg_id,
                event_id,
                ..
            } => {
                let reply = if let Some(id) = msg_id {
                    QqReply::Message { id, sequence: 1 }
                } else if let Some(id) = event_id {
                    QqReply::Event { id }
                } else {
                    QqReply::Proactive
                };
                client.send_channel_image(&channel_id, &name, &bytes, &content, reply)
            }
            Self::Staged {} => unreachable!(),
        };
        receipt(result)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn receipt(result: std::result::Result<QqReceipt, QqError>) -> Result<String> {
    let receipt = result.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
        if e.is_unknown_outcome() {
            Box::new(e)
        } else {
            Box::new(Rejected(e.to_string()))
        }
    })?;
    Ok(json!({"data":receipt.data,"trace_id":receipt.trace_id}).to_string())
}

fn execute_native(client: &QqClient, name: &str, arguments: Value) -> Result<String> {
    match client.execute(name, arguments) {
        Err(error @ QqError::Rejected { code: Some(11253), .. }) if name == "group.members" => {
            Err(Rejected(format!(
                "腾讯拒绝了本次查询。「获取群成员列表」仅对白名单机器人开放，可联系腾讯平台运营申请。查看机器人收到的群 @ 可查询本地收件箱。{error}"
            )).into())
        }
        result => receipt(result),
    }
}

fn registered(name: &str) -> Result<&'static Operation> {
    operation(name).ok_or_else(|| Rejected("QQ 未注册此操作。".into()).into())
}

fn plain_message_target(name: &str, arguments: &Value) -> Option<Scope> {
    let (kind, key) = match name {
        "c2c.send" => (Kind::C2c, "user_openid"),
        "group.send" => (Kind::Group, "group_openid"),
        "channel.send" => (Kind::Channel, "channel_id"),
        "guild_dm.send" => (Kind::GuildDirect, "guild_id"),
        _ => return None,
    };
    let body = arguments["body"].as_object()?;
    let content = body.get("content")?.as_str()?;
    if content.trim().is_empty()
        || content.contains("<qqbot-")
        || (kind != Kind::C2c && (content.contains("@everyone") || content.contains("@全体成员")))
        || body
            .get("msg_type")
            .is_some_and(|value| value.as_u64() != Some(0))
        || body.keys().any(|key| {
            !matches!(
                key.as_str(),
                "content" | "msg_type" | "msg_id" | "event_id" | "msg_seq" | "message_reference"
            )
        })
    {
        return None;
    }
    Some(Scope {
        kind,
        id: arguments["path"][key].as_str()?.to_owned(),
    })
}

impl WorkspacePlugin for QqOperations {
    fn id(&self) -> &'static str {
        "qq"
    }

    fn active_revision(&self) -> Result<Option<String>> {
        plugin::native_epoch(&Vault::open(&self.root)?)
    }

    fn operations(&self) -> Vec<&'static str> {
        plugin::mailbox::OPERATIONS
            .into_iter()
            .chain([COMPOSE])
            .chain(operations().iter().map(|op| op.name))
            .chain(MEDIA)
            .collect()
    }

    fn preloaded_reads(&self) -> &'static [&'static str] {
        &["inbox.recent", "groups.observed"]
    }
    fn consultation_reads(&self) -> &'static [&'static str] {
        &["gateway.status"]
    }

    fn public_draft_operation(&self) -> Option<&'static str> {
        Some(COMPOSE)
    }

    fn describe(&self, name: &str) -> Result<Value> {
        if name == COMPOSE {
            return Ok(
                json!({"operation":name,"arguments":{"brief":"仅含可向收件人公开的写作要求"},"usage":"用户委托代拟 QQ 正文时可用。用户明确给出的原文直接用发送操作照发。"}),
            );
        }
        if plugin::mailbox::OPERATIONS.contains(&name) {
            return Ok(plugin::mailbox::describe(name));
        }
        let example = match name {
            "media.staged" => json!({}),
            "media.upload_file" => {
                json!({"upload_id":"UUID","target":{"scope":"c2c or group","id":"QQ openid"},"file_type":"image, video, voice or file"})
            }
            "media.upload_markdown_image" => json!({"upload_id":"UUID"}),
            "media.send_channel_image" => {
                json!({"upload_id":"UUID","channel_id":"channel ID","content":"optional text","msg_id":"optional original message ID (or event_id)"})
            }
            _ => return Ok(serde_json::to_value(registered(name)?)?),
        };
        Ok(
            json!({"operation":name,"arguments":example,"source":"Use the upload_id of the file chosen by the user in QQ settings."}),
        )
    }

    fn definition(&self, name: &str) -> Option<ToolDefinition> {
        if name == COMPOSE {
            return Some(ToolDefinition {
                description: "用 QQ 插件的回复风格代拟公开正文。草稿只返回给当前任务。".into(),
                input_schema: json!({"type":"object","properties":{"brief":{"type":"string","minLength":1,"maxLength":4000}},"required":["brief"],"additionalProperties":false}),
                effect: ToolEffect::Read,
                receipt: "返回拟好的正文。发送需要另行调用已授权的 QQ 发送操作。".into(),
            });
        }
        let op = operation(name)?;
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        for (group, fields) in [
            ("path", op.path_fields),
            ("query", op.query_fields),
            ("body", op.body_fields),
        ] {
            if fields.is_empty() {
                continue;
            }
            let members = fields
                .iter()
                .map(|key| {
                    let schema = match (group, *key) {
                        ("path", _) | ("body", "content") => json!({"type":"string"}),
                        ("body", "msg_type" | "msg_seq") => json!({"type":"integer"}),
                        _ => json!({}),
                    };
                    ((*key).to_owned(), schema)
                })
                .collect::<serde_json::Map<_, _>>();
            let mut shape =
                json!({"type":"object","properties":members,"additionalProperties":false});
            if group == "path" {
                shape["required"] = json!(fields);
                required.push(group);
            }
            if group == "body" && matches!(name, "c2c.send" | "group.send") {
                required.push(group);
            }
            properties.insert(group.to_owned(), shape);
        }
        Some(ToolDefinition {
            description: op.summary.into(),
            input_schema: json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
            effect: if op.is_write() { ToolEffect::Write } else { ToolEffect::Read },
            receipt: "The operation returns the QQ API response for this route. A confirmed send includes its provider receipt.".into(),
        })
    }

    fn is_write(&self, name: &str, arguments: &Value) -> Result<bool> {
        if name == COMPOSE {
            if arguments["brief"]
                .as_str()
                .is_none_or(|brief| brief.trim().is_empty() || brief.chars().count() > 4000)
            {
                return Err("请输入 1 至 4000 字的公开草稿要求。".into());
            }
            return Ok(false);
        }
        if plugin::mailbox::OPERATIONS.contains(&name) {
            plugin::mailbox::validate(name, arguments)?;
            return Ok(false);
        }
        if MEDIA.contains(&name) {
            return Ok(!matches!(Media::parse(name, arguments)?, Media::Staged {}));
        }
        let op = registered(name)?;
        op.validate(arguments)?;
        Ok(op.is_write())
    }

    fn preauthorizes_write(&self, name: &str, arguments: &Value) -> Result<bool> {
        let Some(scope) = plain_message_target(name, arguments) else {
            return Ok(false);
        };
        plugin::allows_message(&self.root, &scope)
    }

    fn execute(
        &self,
        revision: &str,
        _operation_id: &str,
        name: &str,
        arguments: Value,
    ) -> Result<String> {
        if plugin::mailbox::OPERATIONS.contains(&name) {
            return plugin::mailbox::execute(&self.root, revision, name, &arguments)
                .map_err(|error| Rejected(error.to_string()).into());
        }
        // Authorization failures happen before the network callback. A lost QQ receipt must stay unknown.
        let mut dispatched = false;
        let result = plugin::with_native_client(&self.root, revision, |client| {
            if MEDIA.contains(&name) {
                let media = Media::parse(name, &arguments)?;
                dispatched = true;
                return media.execute(&self.root, revision, client);
            }
            dispatched = true;
            execute_native(client, name, arguments)
        });
        result.map_err(|e| {
            if dispatched {
                e
            } else {
                Box::new(Rejected(e.to_string()))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(debug_assertions, windows))]
    #[test]
    fn group_member_access_denial_preserves_other_qq_results() -> Result<()> {
        let denied = (
            "403 Forbidden",
            r#"{"code":11253,"trace_id":"denied-trace"}"#,
        );
        let (origin, requests) = crate::integrations::tests::responses([
            (
                "200 OK",
                r#"{"access_token":"fixture-token","expires_in":3600}"#,
            ),
            denied,
            denied,
            (
                "503 Service Unavailable",
                r#"{"code":11253,"trace_id":"write-trace"}"#,
            ),
        ]);
        let client = QqClient::for_test_loopback("123", "fixture-secret", &origin)?;
        let group = json!({"path":{"group_openid":"fixture-group"}});
        let denied_members = execute_native(&client, "group.members", group.clone()).unwrap_err();
        assert!(denied_members.is::<Rejected>());
        let explanation = denied_members.to_string();
        assert!(explanation.contains("白名单机器人") && explanation.contains("本地收件箱"));
        assert!(explanation.contains("QQ code 11253") && explanation.contains("denied-trace"));

        let denied_info = execute_native(&client, "group.info", group).unwrap_err();
        assert!(denied_info.is::<Rejected>());
        assert_eq!(
            denied_info.to_string(),
            "QQ rejected the request (HTTP 403, QQ code 11253, trace denied-trace)"
        );

        let lost_write = execute_native(
            &client,
            "group.send",
            json!({
                "path":{"group_openid":"fixture-group"},"body":{"msg_type":0,"content":"fixture"}
            }),
        )
        .unwrap_err();
        assert!(
            matches!(lost_write.downcast_ref::<QqError>(), Some(QqError::UnknownOutcome { trace_id }) if trace_id.as_deref() == Some("write-trace"))
        );

        let [_, members, info, write] = requests.join().map_err(|_| "QQ HTTP fixture failed")?;
        assert_eq!(members.0, "GET /v2/groups/fixture-group/members HTTP/1.1");
        assert_eq!(info.0, "GET /v2/groups/fixture-group/info HTTP/1.1");
        assert_eq!(write.0, "POST /v2/groups/fixture-group/messages HTTP/1.1");
        Ok(())
    }

    #[test]
    fn send_description_and_local_checks_agree_on_the_nested_message() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = QqOperations::new(dir.path().into());
        let definition = host.definition("c2c.send").expect("registered route");
        assert_eq!(definition.effect, ToolEffect::Write);
        assert_eq!(
            definition.input_schema["properties"]["path"]["required"],
            json!(["user_openid"])
        );
        assert!(
            definition.input_schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("body"))
        );
        assert!(
            host.is_write("c2c.send", &json!({"user_openid":"test","content":"hello"}))
                .is_err()
        );
        assert!(host.is_write(
            "c2c.send",
            &json!({"path":{"user_openid":"test"},"body":{"msg_type":0,"content":"hello"}})
        )?);
        Ok(())
    }

    #[test]
    fn media_proposals_accept_only_staged_ids_and_scoped_destinations() -> Result<()> {
        let root = tempfile::tempdir()?;
        let host = QqOperations::new(root.path().into());
        assert!(host.active_revision()?.is_none());
        for name in host.operations() {
            assert!(host.describe(name)?.is_object());
        }
        let id = Uuid::new_v4();
        assert!(!host.is_write("media.staged", &json!({}))?);
        assert!(host.is_write("media.upload_markdown_image", &json!({"upload_id":id}))?);
        assert!(host.is_write(
            "media.upload_file",
            &json!({"upload_id":id,"target":{"scope":"group","id":"g1"},"file_type":"file"})
        )?);
        assert!(host.is_write(
            "media.send_channel_image",
            &json!({"upload_id":id,"channel_id":"c1","msg_id":"m1"})
        )?);
        assert!(
            host.is_write("media.upload_file", &json!({"path":"C:/local.png"}))
                .is_err()
        );
        assert!(
            host.is_write(
                "media.upload_markdown_image",
                &json!({"upload_id":id,"path":"C:/local.png"})
            )
            .is_err()
        );
        assert!(
            host.is_write(
                "media.send_channel_image",
                &json!({"upload_id":id,"channel_id":"../me"})
            )
            .is_err()
        );
        Ok(())
    }
}
