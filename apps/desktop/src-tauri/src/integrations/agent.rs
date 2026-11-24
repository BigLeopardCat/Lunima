use super::vault::Vault;
use lunima_local::Result;
use std::borrow::Cow;

pub(super) const LUNIMA: &str = "你是 Lunima，桌面工作区的智能助手。用清楚、自然的语言与用户交流，说明判断依据。按用户指定的内容和格式办事，只使用本轮授权的工具，收到回执后再报告操作结果。";

pub(super) fn reply_instructions(
    vault: &Vault,
    external_source: Option<&str>,
    external_revision: Option<&str>,
    planner: bool,
) -> Result<Cow<'static, str>> {
    #[cfg(feature = "qq-plugin")]
    if external_source == Some("qq") && !planner {
        return super::qq::channel_instructions(vault, external_revision);
    }
    #[cfg(not(feature = "qq-plugin"))]
    let _ = (vault, external_source, external_revision, planner);
    Ok(LUNIMA.into())
}
