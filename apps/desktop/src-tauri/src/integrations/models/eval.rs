use super::*;
use std::{env, fs, path::Path};

/// Load only the explicitly selected provider profile from the configured desktop workspace.
pub(super) fn configured() -> Result<(String, Profile, PathBuf)> {
    let (workspace, selection, report) = configured_selection()?;
    let profile = selected_profile(&Vault::open(&workspace)?, &selection)?;
    Ok((selection.model, profile, report))
}

pub(in crate::integrations) fn configured_selection() -> Result<(PathBuf, Selection, PathBuf)> {
    let workspace = PathBuf::from(env::var("LUNIMA_EVAL_MODEL_WORKSPACE")?);
    if !workspace.join("connections.sqlite").is_file() {
        return Err("configured desktop workspace not found".into());
    }
    let model = env::var("LUNIMA_EVAL_MODEL")?;
    let report = PathBuf::from(env::var("LUNIMA_EVAL_REPORT")?);
    let directory = report
        .parent()
        .filter(|p| *p != Path::new(""))
        .ok_or("report requires a parent directory")?;
    fs::create_dir_all(directory)?;
    let vault = Vault::open(&workspace)?;
    let approved = summaries(&vault)?
        .into_iter()
        .find(|p| {
            p["models"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(&model)))
        })
        .ok_or("requested model is not configured")?;
    let selection = Selection {
        profile: approved["id"].as_str().ok_or("missing profile")?.into(),
        model,
    };
    Ok((workspace, selection, report))
}
