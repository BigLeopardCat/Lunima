use super::*;
use crate::integrations::tests::service;
use uuid::Uuid;

fn profile(vault: &Vault, base: &str, key: &str) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    vault.save(
        &storage_key(&id)?,
        &Profile {
            name: "fixture".into(),
            base_url: base.into(),
            key: key.into(),
            models: vec!["fixture".into()],
        },
    )?;
    Ok(id)
}

#[test]
fn metered_web_tools_use_the_selected_official_profile_and_preserve_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let vault = Vault::open(dir.path())?;
    let go = profile(
        &vault,
        "https://opencode.ai/inference/go/openai/v1",
        "other-provider",
    )?;
    let deepseek = profile(&vault, "https://api.deepseek.com/v1/", "official-test-key")?;
    let mut plugin = WebTools::new(dir.path().to_owned());
    assert!(plugin.active_revision()?.is_none());
    assert!(set_enabled(&vault, &go, true).is_err());
    assert!(plugin.active_revision()?.is_none());
    for invalid in [
        "https://api.deepseek.com.evil.test",
        "https://u@api.deepseek.com/v1",
        "https://api.deepseek.com:444/v1",
        "http://api.deepseek.com/v1",
        "https://api.deepseek.com/v1?key=1",
    ] {
        assert!(!official(invalid));
    }
    set_enabled(&vault, &deepseek, true)?;
    let revision = plugin.active_revision()?.unwrap();
    for name in plugin.operations() {
        assert_eq!(plugin.definition(name).unwrap().effect, ToolEffect::Read);
    }
    assert!(
        plugin
            .is_write("search", &json!({"query":" ", "count":0}))
            .is_err()
    );
    assert!(
        plugin
            .is_write("fetch", &json!({"url":"https://user:pwd@example.org/x"}))
            .is_err()
    );
    let (url, request) = service(
        &json!({"results":[{"url":"https://example.org/article",
        "title":"An article","snippet":"snippet","summary":"summary","date":"2026-05-02"}]})
        .to_string(),
    );
    plugin.endpoint = Some(url);
    let query = json!({"query":"site:example.org article"});
    let actual: Value =
        serde_json::from_str(&plugin.execute(&revision, "op-search", "search", query.clone())?)?;
    assert_eq!(actual["results"][0]["url"], "https://example.org/article");
    assert_eq!(actual["results"][0]["summary"], "summary");
    assert_eq!(actual["truncated"], false);
    assert_eq!(actual["billable_result"], true);
    let (route, auth, body) = request.join().unwrap();
    assert_eq!(route, "POST /v1/tools/search HTTP/1.1");
    assert_eq!(auth, "Bearer official-test-key");
    assert_eq!(
        body,
        json!({"query":query["query"],"need_content":false,"count":5})
    );
    let (url, request) =
        service(&json!({"title":"Source","content":"界".repeat(FETCH_CHARS+1)}).to_string());
    plugin.endpoint = Some(url);
    let args = json!({"url":"https://example.org/article"});
    let actual: Value =
        serde_json::from_str(&plugin.execute(&revision, "op-fetch", "fetch", args.clone())?)?;
    assert_eq!(actual["url"], args["url"]);
    assert_eq!(
        actual["markdown"].as_str().unwrap().chars().count(),
        FETCH_CHARS
    );
    assert_eq!(actual["truncated"], true);
    assert_eq!(actual["billable_result"], true);
    assert_eq!(
        request.join().unwrap(),
        (
            "POST /v1/tools/fetch HTTP/1.1".into(),
            "Bearer official-test-key".into(),
            args
        )
    );
    assert!(matches!(
        plugin.reconcile_read("fetch"),
        Reconciliation::Unknown(_)
    ));

    set_enabled(&vault, &deepseek, false)?;
    assert!(
        plugin
            .execute(&revision, "disabled", "search", query.clone())
            .is_err()
    );
    set_enabled(&vault, &deepseek, true)?;
    assert_ne!(plugin.active_revision()?.unwrap(), revision);
    vault.remove(&storage_key(&deepseek)?)?;
    assert!(plugin.active_revision()?.is_none());
    Ok(())
}

#[test]
fn metered_web_tools_report_empty_results_and_provider_errors() -> Result<()> {
    let client = http()?;
    let body = request("search", &json!({"query":"fixture"}))?;
    let (url, captured) = service(r#"{"results":[]}"#);
    let result: Value = serde_json::from_str(&execute(&client, &url, "fixture", "search", &body)?)?;
    assert_eq!(result["results"], json!([]));
    assert_eq!(result["billable_result"], false);
    captured.join().unwrap();

    let (url, captured) = crate::integrations::tests::responses([(
        "429 Too Many Requests",
        r#"{"error":{"message":"private provider diagnostics"}}"#,
    )]);
    let error = execute(&client, &url, "fixture", "search", &body)
        .unwrap_err()
        .to_string();
    assert!(error.contains("429"));
    assert!(!error.contains("private provider diagnostics"));
    captured.join().unwrap();
    Ok(())
}
