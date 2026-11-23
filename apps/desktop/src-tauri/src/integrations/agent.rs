use super::vault::Vault;
use lunima_local::Result;
use serde::Serialize;

const KEY: &str = "agent_instructions";

#[derive(Default, Serialize)]
pub(super) struct Instructions {
    pub text: String,
    pub revision: Option<String>,
}

pub(super) fn load(vault: &Vault) -> Result<Instructions> {
    Ok(vault
        .load::<String>(KEY)?
        .map_or_else(Instructions::default, |(revision, text)| Instructions {
            text,
            revision: Some(revision),
        }))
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
