use super::*;
use sha2::{Digest, Sha256};
use std::{env, fs};

const FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../sdk/python/evals/evidence_cases.json"
));
const PROMPT: &str = concat!(
    "根据提供的资料回答用户的问题，只返回一个 JSON 对象。",
    "如果资料充分，请从 passages 中连续逐字摘录能回答问题的原文。",
    "answer 和 citation.quote 必须完全相同。citation 还需要该段原样的 source、location 和整数 revision。",
    "如果资料不足，返回 {\"answer\":null,\"citation\":null}。不要输出 Markdown。"
);

fn selected(fixture: &Value) -> Result<Vec<&Value>> {
    let cases = fixture["cases"].as_array().ok_or("missing frozen cases")?;
    let mut result = Vec::new();
    for collection in ["blog", "python"] {
        for expects_abstention in [false, true] {
            let case = cases.iter().find(|c| {
                c["collection"] == collection
                    && c["split"] == "holdout"
                    && c["gold"]
                        .as_array()
                        .is_some_and(|labels| labels.is_empty() == expects_abstention)
            });
            result.push(case.ok_or("missing held-out case for the public replay")?);
        }
    }
    Ok(result)
}

// Rebuild the wire input from known public text. The SDK report determines which frozen
// passages were admitted and in which order. Extra report fields never enter a request.
fn inputs(fixture: &Value, rows: &[Value]) -> Result<Vec<(String, Value)>> {
    let sources = fixture["sources"]
        .as_array()
        .ok_or("missing frozen sources")?;
    let mut output = Vec::new();
    for case in selected(fixture)? {
        let id = case["id"].as_str().ok_or("missing case ID")?;
        let mut matches = rows
            .iter()
            .filter(|r| r["id"] == id && r["method"] == "lexical" && r["query_mode"] == "raw");
        let row = matches.next().ok_or("missing recorded SDK callback")?;
        if matches.next().is_some()
            || row["state"] != "completed"
            || row["model_calls"] != 1
            || row["split"] != "holdout"
            || row["collection"] != case["collection"]
            || row["query"] != case["query"]
            || row["retrieval_query"] != case["query"]
        {
            return Err("recorded callback does not match the frozen question".into());
        }
        let mut passages = Vec::new();
        for item in row["admitted"].as_array().ok_or("missing model evidence")? {
            let doc = sources
                .iter()
                .find(|s| s["source"] == item["source"] && s["collection"] == case["collection"])
                .ok_or("unknown or out-of-scope source")?;
            let location = item["location"]
                .as_str()
                .ok_or("missing passage location")?;
            let text = doc["passages"]
                .get(location)
                .and_then(Value::as_str)
                .ok_or("unknown public passage")?;
            if item["kind"] != "passage"
                || item["collection"] != doc["collection"]
                || item["revision"] != doc["revision"]
                || item["text"] != text
            {
                return Err("model evidence differs from its frozen public revision".into());
            }
            passages.push(json!({
                "source": doc["source"], "location": location,
                "revision": doc["revision"], "text": text,
            }));
        }
        output.push((
            id.to_owned(),
            json!({"question":case["query"],"passages":passages}),
        ));
    }
    Ok(output)
}

#[test]
#[ignore = "sends four held-out synthetic questions and their admitted public evidence to the configured provider"]
fn assess_hosted_evidence() -> Result<()> {
    let bytes = fs::read(env::var("LUNIMA_EVAL_EVIDENCE")?)?;
    let matrix: Value = serde_json::from_slice(&bytes)?;
    let mut fixture: Value = serde_json::from_str(FIXTURE)?;
    fixture.sort_all_objects();
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&fixture)?));
    if matrix["suite"] != "cited-evidence-and-memory-v1"
        || matrix["fixture"]["fixture_sha256"] != digest
    {
        return Err("the SDK report uses a different frozen fixture".into());
    }
    let questions = inputs(
        &fixture,
        matrix["retrieval"]["sqlite"]["rows"]
            .as_array()
            .ok_or("missing SQLite evaluation rows")?,
    )?;
    let (model, profile, report) = eval::configured()?;
    let workspace = tempfile::tempdir()?;
    let provider = Provider::new(workspace.path().into())?;
    let output = fs::File::create_new(report)?;
    let mut replies = Vec::new();
    for (id, question) in questions {
        let payload = Completion {
            model: &model,
            messages: vec![
                WireMessage {
                    role: "system",
                    content: Content::Text(PROMPT.into()),
                },
                WireMessage {
                    role: "user",
                    content: Content::Text(serde_json::to_string(&question)?.into()),
                },
            ],
            stream: false,
            tools: None,
        };
        let started = Instant::now();
        let reply = provider.send_completion(
            &profile,
            &Uuid::new_v4().to_string(),
            payload,
            None,
            false,
            false,
        );
        let fields = match reply {
            Ok(text) => json!({"raw": text}),
            Err(err) if err.is::<ModelRateLimited>() => json!({"error":"rate_limited"}),
            Err(_) => json!({"error":"transport_error"}),
        };
        replies
            .push(json!({"id": id, "elapsed_ms": started.elapsed().as_millis(), "reply": fields}));
    }
    serde_json::to_writer_pretty(
        output,
        &json!({
            "suite": "hosted-evidence-replay-v1", "model": model, "fixture_sha256": digest,
            "matrix_sha256": format!("{:x}", Sha256::digest(bytes)), "replies": replies,
        }),
    )?;
    Ok(())
}

#[test]
fn evidence_replay_only_exports_frozen_questions_and_passages() -> Result<()> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let mut rows = Vec::new();
    for case in selected(&fixture)? {
        let doc = fixture["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|doc| doc["collection"] == case["collection"])
            .unwrap();
        let (location, text) = doc["passages"].as_object().unwrap().iter().next().unwrap();
        rows.push(json!({"id":case["id"], "method":"lexical", "query_mode":"raw", "split":"holdout",
            "state":"completed", "model_calls":1, "query":case["query"], "retrieval_query":case["query"],
            "collection":case["collection"], "admitted":[{"kind":"passage", "source":doc["source"],
                "collection":doc["collection"], "location":location,"revision":doc["revision"],
                "text":text,"untrusted":"private-marker"}], "extra":"private-marker"}));
    }
    let accepted = inputs(&fixture, &rows)?;
    assert_eq!(accepted.len(), 4);
    for (_, input) in accepted {
        assert_eq!(input.as_object().unwrap().len(), 2);
        assert_eq!(input["passages"][0].as_object().unwrap().len(), 4);
        assert!(!input.to_string().contains("private-marker"));
    }
    let good = rows[0].clone();
    rows[0]["query"] = json!("unregistered user question");
    assert!(inputs(&fixture, &rows).is_err());
    rows[0] = good.clone();
    rows[0]["admitted"][0]["text"] = json!("unregistered passage");
    assert!(inputs(&fixture, &rows).is_err());
    rows[0] = good.clone();
    rows[0]["admitted"][0]["revision"] = json!(42);
    assert!(inputs(&fixture, &rows).is_err());
    rows[0] = good;
    rows[0]["admitted"] = rows[2]["admitted"].clone();
    assert!(inputs(&fixture, &rows).is_err());
    Ok(())
}
