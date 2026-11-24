use super::*;
use sha2::{Digest, Sha256};
use std::{env, fs, io::Write};

const CASES: [&str; 6] = [
    "multiple_1",
    "multiple_2",
    "multiple_5",
    "multiple_8",
    "irrelevance_12",
    "irrelevance_15",
];
const REQUEST_SHA256: &str = "8b04a52d6d4f4056f4fa43c3e8665e93a03e69df47ede555b7b2998790924f98";

#[derive(Deserialize)]
struct Request {
    id: String,
    messages: Vec<Value>,
    tools: Vec<Value>,
}

#[test]
#[ignore = "requires an authorized configured Windows model profile and sends six requests"]
fn configured_desktop_model_bfcl() -> Result<()> {
    let requests = fs::read(env::var("LUNIMA_EVAL_BFCL_REQUESTS")?)?;
    if format!("{:x}", Sha256::digest(&requests)) != REQUEST_SHA256 {
        return Err("the input is not the frozen public BFCL request file".into());
    }
    let requests: Vec<Request> = serde_json::from_slice(&requests)?;
    if !requests.iter().map(|row| row.id.as_str()).eq(CASES) {
        return Err("unexpected BFCL sample IDs".into());
    }

    let (model, profile, report) = eval::configured()?;
    let http = super::super::http()?;
    let mut output = fs::File::create_new(report)?;
    let mut replies = Vec::with_capacity(CASES.len());
    for request in requests {
        let session = Uuid::new_v4().to_string();
        let started = Instant::now();
        let response = profile
            .request(
                &http,
                reqwest::Method::POST,
                "chat/completions",
                Some(&session),
            )?
            .json(&json!({
                "model": model,
                "messages": request.messages,
                "tools": request.tools,
                "stream": false
            }))
            .timeout(Duration::from_secs(30))
            .send();
        let mut row = json!({"id": request.id, "model": model});
        match response {
            Ok(response) => {
                let status = response.status();
                row["http_status"] = json!(status.as_u16());
                if status.is_success() {
                    match json_body(response) {
                        Ok(body) if body["choices"][0]["message"]["role"] == "assistant" => {
                            row["message"] = body["choices"][0]["message"].clone();
                        }
                        _ => row["error"] = json!("invalid_assistant_message"),
                    }
                } else {
                    row["error"] = json!("http_error");
                }
            }
            Err(error) if error.is_timeout() => row["error"] = json!("timeout"),
            Err(_) => row["error"] = json!("transport_error"),
        }
        row["elapsed_ms"] = json!(started.elapsed().as_millis());
        replies.push(row);
    }
    serde_json::to_writer_pretty(&mut output, &replies)?;
    writeln!(output)?;
    if replies.iter().any(|row| row.get("error").is_some()) {
        return Err("one or more BFCL provider requests failed; see the report".into());
    }
    Ok(())
}
