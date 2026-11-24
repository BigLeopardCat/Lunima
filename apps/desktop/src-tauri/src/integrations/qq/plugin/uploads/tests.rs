use super::super::{CONFIG, Config, Kind, PrivateReplies, Store, native_epoch, with_native_client};
use super::*;
use crate::integrations::{self, Action, Activities};
use serde_json::json;

fn seed(root: &Path) -> Result<String> {
    let vault = Vault::open(root)?;
    let epoch = Uuid::new_v4();
    vault.save(
        CONFIG,
        &Config {
            app_id: "100000041".into(),
            secret: "test-fixture-only".into(),
            verified_at: Some(now()),
            enabled: true,
            subscriptions: vec![Kind::C2c],
            scopes: Vec::new(),
            private_replies: PrivateReplies::All,
            all_group_mentions: false,
            notify_owner: false,
            owner_epoch: Uuid::nil(),
            profile: None,
            model: None,
            reply_style: String::new(),
            allow_images: false,
            event_intents: Vec::new(),
            epoch,
        },
    )?;
    Ok(epoch.to_string())
}

#[test]
#[ignore = "seeds a synthetic enabled account for the QQ WebView2 fixture in a temporary workspace"]
fn qq_media_webview_fixture() -> Result<()> {
    let root = std::env::var_os("LUNIMA_QQ_MEDIA_TEST_ROOT")
        .ok_or("missing QQ media fixture workspace")?;
    let root = Path::new(&root);
    let epoch = Uuid::parse_str(&seed(root)?)?;
    Store::open(root)?.set_status(epoch, "connected", None)?;
    Ok(())
}

fn action(root: &Path, command: Value) -> Result<Value> {
    integrations::run(
        root,
        &Activities::default(),
        serde_json::from_value(command)?,
    )
}

fn stage_media(root: &Path, revision: &str, name: &str, bytes: &[u8]) -> Result<Value> {
    action(
        root,
        json!({"action":"stage_qq_media","revision":revision,"name":name,"data":STANDARD.encode(bytes)}),
    )
}

#[test]
fn qq_staging_is_protected_and_revoked_with_its_account_epoch() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let revision = seed(root)?;
    let old = Uuid::new_v4().to_string();
    let media = b"\x00\xc3\x28this file was only selected for QQ";
    assert!(stage_media(root, &old, "meeting.mp4", media).is_err());
    assert!(stage_media(root, &revision, "C:\\meeting.mp4", media).is_err());
    assert!(stage_media(root, &revision, "empty.mp4", b"").is_err());
    assert!(!root.join(DATABASE).exists());
    let staged = stage_media(root, &revision, "meeting.mp4", media)?;
    assert_eq!(staged["qq"]["upload_revision"], revision);
    let uploads = &staged["qq"]["uploads"];
    let file = &uploads[0];
    assert_eq!(file["name"], "meeting.mp4");
    assert_eq!(file["size_bytes"], media.len());
    assert!(file["expires_at"].as_u64().unwrap() <= now() + TTL);
    assert!(file.get("payload").is_none());
    let id = file["id"].as_str().unwrap();
    with_native_client(root, &revision, |_| {
        assert_eq!(list_uploads(root, &revision)?, *uploads);
        let (name, bytes) = read_upload(root, &revision, id)?;
        assert_eq!(name, "meeting.mp4");
        assert_eq!(bytes, media);
        Ok(())
    })?;
    let raw = std::fs::read(root.join(DATABASE))?;
    assert!(!raw.windows(media.len()).any(|window| window == media));
    let other = tempfile::tempdir()?;
    let other_epoch = seed(other.path())?;
    assert!(read_upload(other.path(), &revision, id).is_err());
    assert!(read_upload(other.path(), &other_epoch, id).is_err());
    assert!(read_upload(root, &old, id).is_err());
    assert_eq!(
        action(root, json!({"action":"remove_qq_media","id":id}))?["qq"]["uploads"],
        json!([])
    );
    assert!(read_upload(root, &revision, id).is_err());

    let replacement = stage_media(root, &revision, "test.ogg", media)?;
    let replacement_id = replacement["qq"]["uploads"][0]["id"].as_str().unwrap();
    let stopped = integrations::run(
        root,
        &Activities::default(),
        Action::SetQqEnabled { enabled: false },
    )?;
    assert!(stopped["qq"]["upload_revision"].is_null());
    assert_eq!(stopped["qq"]["uploads"], json!([]));
    assert!(read_upload(root, &revision, replacement_id).is_err());
    let vault = Vault::open(root)?;
    integrations::run(
        root,
        &Activities::default(),
        Action::SetQqEnabled { enabled: true },
    )?;
    let new_revision = native_epoch(&vault)?.unwrap();
    assert_ne!(new_revision, revision);
    assert!(stage_media(root, &revision, "test.ogg", media).is_err());
    assert_eq!(list_uploads(root, &new_revision)?, json!([]));
    stage_media(root, &new_revision, "farewell.txt", media)?;
    integrations::run(root, &Activities::default(), Action::RemoveQq)?;
    let db = Connection::open(root.join(DATABASE))?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM uploads", [], |r| r.get::<_, i64>(0))?,
        0
    );
    assert!(list_uploads(root, &new_revision).is_err());
    Ok(())
}

#[test]
fn staged_media_honors_expiry_and_file_count() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let epoch = seed(root)?;
    let mut id = String::new();
    for index in 0..MAX_FILES {
        let staged = stage_media(root, &epoch, &format!("test-{index}.dat"), b"test")?;
        id = staged["qq"]["uploads"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
    }
    assert!(stage_media(root, &epoch, "too-many.dat", b"test").is_err());
    let db = Connection::open(root.join(DATABASE))?;
    db.execute("UPDATE uploads SET expires_at=0 WHERE id=?1", [&id])?;
    assert!(read_upload(root, &epoch, &id).is_err());
    assert_eq!(
        list_uploads(root, &epoch)?.as_array().unwrap().len(),
        MAX_FILES - 1
    );
    clear_expired(root)?;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM uploads", [], |r| r.get::<_, usize>(0))?,
        MAX_FILES - 1
    );
    stage_media(root, &epoch, "new.dat", b"test")?;
    assert_eq!(
        list_uploads(root, &epoch)?.as_array().unwrap().len(),
        MAX_FILES
    );
    Ok(())
}
