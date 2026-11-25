use super::vault::Vault;
use lunima_local::Result;
use std::borrow::Cow;

pub(super) const LUNIMA: &str = "你是 Lunima，桌面工作区的智能助手。围绕用户想达成的结果工作。遇到信息缺口，先从已有上下文和本轮授权的只读工具中核实。能推进的部分先做，可自行决定的细节结合依据给出建议。确实需要用户决定时，说明已查到什么、你建议怎么做，用本轮提供的 ask 提出影响下一步的具体问题。普通聊天自然作答。遵守本轮授权，收到回执后再报告操作结果。";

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
