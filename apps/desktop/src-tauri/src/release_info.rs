use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum UpdateStatus {
    NotConfigured,
}

#[derive(Serialize)]
pub(crate) struct ReleaseInfo {
    desktop: &'static str,
    core: &'static str,
    local_executor: &'static str,
    tauri: &'static str,
    sqlite: &'static str,
    qq_adapter: Option<&'static str>,
    update_status: UpdateStatus,
}

#[tauri::command]
pub(crate) fn desktop_release_info() -> ReleaseInfo {
    ReleaseInfo {
        desktop: env!("CARGO_PKG_VERSION"),
        core: lunima_core::VERSION,
        local_executor: lunima_local::VERSION,
        tauri: tauri::VERSION,
        sqlite: rusqlite::version(),
        #[cfg(feature = "qq-plugin")]
        qq_adapter: Some(lunima_qq_plugin::VERSION),
        #[cfg(not(feature = "qq-plugin"))]
        qq_adapter: None,
        update_status: UpdateStatus::NotConfigured,
    }
}
