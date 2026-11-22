#[path = "src/integrations/gmail/client.rs"]
mod client;

fn main() {
    use std::{env, fs, path::PathBuf};
    println!("cargo:rerun-if-env-changed=LUNIMA_GOOGLE_OAUTH_CLIENT_FILE");
    let bundled = env::var_os("LUNIMA_GOOGLE_OAUTH_CLIENT_FILE")
        .filter(|path| !path.is_empty())
        .map(|path| {
            let path = fs::canonicalize(path).expect("Lunima Google desktop client file not found");
            println!("cargo:rerun-if-changed={}", path.display());
            let raw = fs::read_to_string(path).expect("Cannot read the Google desktop client file");
            serde_json::to_string(
                &client::parse(&raw).expect("Invalid Google desktop OAuth client"),
            )
            .unwrap()
        })
        .unwrap_or_default();
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("gmail-client.json"),
        bundled,
    )
    .expect("Cannot prepare the bundled Google desktop client");
    tauri_build::build()
}
