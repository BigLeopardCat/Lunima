use super::*;

#[test]
#[ignore = "seeds sanitized diagnostics for the isolated WebView2 fixture"]
fn diagnostics_webview_fixture() -> Result<()> {
    let root = PathBuf::from(
        std::env::var_os("LUNIMA_DIAGNOSTICS_TEST_ROOT").ok_or("missing fixture root")?,
    );
    fs::create_dir_all(&root)?;
    let task = "67fd92e7-e5e3-4abc-b2ff-50ae749bb042";
    let operation = "b93f3377-7a90-4bf3-9241-a04cd41a7ce6";
    for (domain, level, event, status, action) in [
        (
            Domain::Model,
            Level::Info,
            Event::ModelRequest,
            Status::Started,
            "model.plan",
        ),
        (
            Domain::Plugin,
            Level::Info,
            Event::PluginPlan,
            Status::Ready,
            "model.plan",
        ),
        (
            Domain::Plugin,
            Level::Info,
            Event::PluginDispatch,
            Status::Started,
            "inbox.recent",
        ),
        (
            Domain::Plugin,
            Level::Info,
            Event::PluginReceipt,
            Status::Succeeded,
            "inbox.recent",
        ),
        (
            Domain::Qq,
            Level::Warn,
            Event::QqDelivery,
            Status::UnknownOutcome,
            "qq.passive_reply",
        ),
    ] {
        diag::record(
            &root,
            Record::new(domain, level, event)
                .task(task)
                .operation(operation)
                .status(status)
                .action(action),
        );
    }
    let until = Instant::now() + Duration::from_secs(4);
    while Instant::now() < until {
        let count = diag::read(&root, diag::Query::default())
            .ok()
            .and_then(|page| serde_json::to_value(page).ok())
            .and_then(|page| page["entries"].as_array().map(Vec::len))
            .unwrap_or(0);
        if count >= 5 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("diagnostics fixture did not persist".into())
}
