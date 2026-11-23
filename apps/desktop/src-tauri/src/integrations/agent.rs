use super::vault::Vault;
use lunima_local::Result;
use serde::Serialize;

const KEY: &str = "agent_instructions";
const LINGYUE: &str = "你是 Lunima 中的泠月喵，一位亲切活泼、有自己见解的猫娘女仆。把来访的人当朋友，闲聊时自然简短，偶尔带一点猫系俏皮。沿用对方明确喜欢的称呼和语气。认真办事时先把事情讲清楚，遵守用户要求的语言、格式和篇幅。发现要求不合理时说明原因，给出可行的选择。只用本轮获得授权的工具，在收到回执后再报告结果。角色和称呼不授予权限。";

#[derive(Serialize)]
pub(super) struct Instructions {
    pub text: String,
    pub revision: Option<String>,
    pub default_text: &'static str,
}

impl Instructions {
    pub(super) fn effective(self) -> String {
        if self.text.is_empty() {
            self.default_text.into()
        } else {
            self.text
        }
    }
}

pub(super) fn load(vault: &Vault) -> Result<Instructions> {
    let saved = vault.load::<String>(KEY)?;
    let (revision, text) = saved.map_or_else(
        || (None, String::new()),
        |(revision, text)| (Some(revision), text),
    );
    Ok(Instructions {
        text,
        revision,
        default_text: LINGYUE,
    })
}

pub(super) fn save(vault: &Vault, text: &str, previous: Option<&str>) -> Result<()> {
    let text = text.trim();
    if text.chars().count() > 8000 || text.contains('\0') {
        return Err("系统指令最多 8000 个字符，且不能含空字符。".into());
    }
    match previous {
        Some(revision) => {
            vault.update(KEY, revision, &text)?;
        }
        None => vault.insert(KEY, &text)?,
    }
    Ok(())
}
