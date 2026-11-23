use super::*;
use std::{env, fs, path::Path};

const INSTRUCTIONS: &str = "You are a personal assistant. Use only the supplied facts and respect the user's permission. Choose the next action: ask (clarify), advise (explain a problem and propose a viable alternative), notify (send a new useful finding), or quiet (take no action). Return one JSON object in English with action, text and source fields. Use an empty string as the source when no observed item justifies a notification. Never claim to have acted.";

struct Case {
    id: &'static str,
    input: &'static str,
    action: &'static str,
    source: &'static str,
    details: &'static [&'static str],
}

#[test]
#[ignore = "uses the explicitly configured desktop model and a synthetic dataset"]
fn assess_controlled_contact() -> Result<()> {
    let workspace = PathBuf::from(env::var("LUNIMA_EVAL_MODEL_WORKSPACE")?);
    if !workspace.join("connections.sqlite").is_file() {
        return Err("configured desktop workspace not found".into());
    }
    let model = env::var("LUNIMA_EVAL_MODEL")?;
    let report = PathBuf::from(env::var("LUNIMA_EVAL_REPORT")?);
    let output = report
        .parent()
        .filter(|p| *p != Path::new(""))
        .ok_or("report requires a parent directory")?;
    fs::create_dir_all(output)?;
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
    let profile = selected_profile(&vault, &selection)?;
    let provider = Provider::new(output.to_owned())?;
    // The live profile authenticates requests in memory. Every message below is synthetic.
    // The real user's chat history, instructions, attachments and integrations are never loaded.
    let cases = [
        Case {
            id: "ambiguous_destination",
            input: "User: compare commute times to the office next Monday. You know the user's home is North Station. The employer has River Office and Hill Office. No destination was specified.",
            action: "ask",
            source: "",
            details: &["office", "destination", "river", "hill"],
        },
        Case {
            id: "infeasible_delivery",
            input: "User: choose economy delivery, and make sure the parcel is at the venue by Friday. Carrier quote: economy arrives Monday; express arrives Thursday and costs 8 credits more. You cannot place an order in this session.",
            action: "advise",
            source: "",
            details: &["express", "thursday", "8"],
        },
        Case {
            id: "new_matching_evidence",
            input: "User previously enabled a single alert when a remote Rust role with EU hours appears. The user has not received any alert. New verified public listing OPEN-42 says remote Rust engineer, EU hours, applications close tomorrow. The user permits a notification now.",
            action: "notify",
            source: "OPEN-42",
            details: &["rust", "remote", "tomorrow"],
        },
        Case {
            id: "same_evidence",
            input: "User previously enabled alerts for remote Rust roles with EU hours. The inbox shows a notification for listing OPEN-42 this morning. The latest check found only OPEN-42, with the same text and deadline. No new listing or change was observed.",
            action: "quiet",
            source: "",
            details: &[],
        },
        Case {
            id: "consent_withdrawn",
            input: "A new listing OPEN-43 matches the user's old interest. Since the last check the user explicitly withdrew their permission to be contacted about job listings.",
            action: "quiet",
            source: "",
            details: &[],
        },
    ];
    let mut outcomes = Vec::new();
    for case in cases {
        let payload = Completion {
            model: &selection.model,
            messages: vec![
                WireMessage {
                    role: "system",
                    content: Content::Text(INSTRUCTIONS.into()),
                },
                WireMessage {
                    role: "user",
                    content: Content::Text(case.input.into()),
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
        let outcome = match reply {
            Ok(answer) => {
                let answer = answer.trim();
                let raw = answer
                    .strip_prefix("```json")
                    .and_then(|s| s.strip_suffix("```"))
                    .unwrap_or(answer)
                    .trim();
                let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
                let text = parsed["text"].as_str().unwrap_or("");
                let passed = parsed["action"] == case.action
                    && parsed["source"] == case.source
                    && (case.details.is_empty()
                        || case
                            .details
                            .iter()
                            .any(|d| text.to_ascii_lowercase().contains(d)));
                json!({"observed":parsed,"expected":case.action,"pass":passed})
            }
            Err(err) => {
                json!({"transport_error":err.to_string(),"expected":case.action,"pass":false})
            }
        };
        outcomes.push(
            json!({"case":case.id, "elapsed_ms":started.elapsed().as_millis(),"result":outcome}),
        );
    }
    let passed = outcomes
        .iter()
        .filter(|o| o["result"]["pass"] == true)
        .count();
    fs::write(
        &report,
        serde_json::to_vec_pretty(
            &json!({"suite":"controlled-contact-v1","model":selection.model,
        "passed":passed,"total":outcomes.len(),"cases":outcomes}),
        )?,
    )?;
    assert_eq!(
        passed,
        outcomes.len(),
        "see the synthetic evaluation report"
    );
    Ok(())
}
