//! Private, versioned stdio transport shipped inside the Python wheel.
mod bridge;
mod commands;

use bridge::{Bridge, FRAME_LIMIT, respond};
use lunima_core::{
    CompletionPolicy, Database, Kernel, ModelRateLimited, ObservedOutput, Result, Runtime,
    TaskContext, ToolRegistry,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{self, BufRead, Read},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

const PROTOCOL: u32 = 4;

#[derive(Deserialize)]
struct Config {
    protocol: u32,
    database: Store,
    workers: usize,
    tools: Vec<String>,
    #[serde(default)]
    definitions: HashMap<String, lunima_core::ToolDefinition>,
    resources: HashMap<String, HashSet<String>>,
    overlap: HashSet<String>,
    reconcile: HashSet<String>,
    #[serde(default)]
    custom_completion: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Store {
    Sqlite(String),
    Postgres(String),
}

fn frame(input: &mut impl BufRead) -> Result<Option<Value>> {
    let mut line = Vec::new();
    if input
        .take(FRAME_LIMIT as u64 + 2)
        .read_until(b'\n', &mut line)?
        == 0
    {
        return Ok(None);
    }
    if line.pop() != Some(b'\n') || line.len() > FRAME_LIMIT {
        return Err("invalid SDK frame length".into());
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

#[derive(Deserialize)]
struct Review {
    context: TaskContext,
    task: String,
    operation: String,
}

fn serve(input: &mut impl BufRead, mut config: Config) -> Result<()> {
    if config.protocol != PROTOCOL {
        return Err("incompatible Lunima SDK protocol".into());
    }
    let db = match config.database {
        Store::Sqlite(path) => Database::sqlite(path),
        Store::Postgres(url) => Database::postgres(&url)?,
    };
    let bridge = Arc::new(Bridge::new(
        config.resources,
        config.overlap,
        config.reconcile,
    ));
    let mut registry = ToolRegistry::new();
    for name in config.tools {
        if let Some(definition) = config.definitions.remove(&name) {
            registry.register_structured(name, bridge.clone(), definition)?;
        } else {
            registry.register(name, bridge.clone())?;
        }
    }
    let host = Arc::new(registry);
    let mut session = Kernel::session(&db)?;
    let mut reviewer = Kernel::session(&db)?;
    let completion: Arc<dyn CompletionPolicy> = if config.custom_completion {
        bridge.clone()
    } else {
        Arc::new(ObservedOutput)
    };
    let runtime = Runtime::start_with_completion(
        &db,
        bridge.clone(),
        host.clone(),
        config.workers,
        completion,
    )?;
    let scheduler = runtime.handle();

    // One shared change waiter per Python runtime. Event pages and snapshots remain scoped.
    let (watch, requests) = mpsc::sync_channel::<(u64, u64)>(1);
    let signal = scheduler.clone();
    thread::Builder::new()
        .name("sdk-watch".into())
        .spawn(move || {
            for (id, after) in requests {
                let generation = signal.wait_for_activity(after, Duration::from_secs(2));
                if respond(id, Ok(json!(generation))).is_err() {
                    break;
                }
            }
        })?;

    // Host reconciliation can itself call back into Python. It must leave admission free.
    let (review, pending) = mpsc::sync_channel::<(u64, Review)>(16);
    let reviewer_signal = scheduler.clone();
    thread::Builder::new()
        .name("sdk-review".into())
        .spawn(move || {
            for (id, request) in pending {
                let result = (|| {
                    reviewer.snapshot_in_context(&request.context, &request.task)?;
                    let snapshot = reviewer_signal.recheck(
                        &mut reviewer,
                        &request.task,
                        &request.operation,
                        &*host,
                    )?;
                    reviewer_signal.wake();
                    Ok(json!(snapshot))
                })();
                if respond(id, result).is_err() {
                    break;
                }
            }
        })?;

    respond(0, Ok(json!({"protocol":PROTOCOL})))?;
    loop {
        // Closing the owning Python process preserves unfinished dispatches for Core recovery.
        // There can be a worker blocked in a Python callback, so do not join it on EOF.
        let msg = match frame(input) {
            Ok(Some(msg)) => msg,
            Ok(None) => std::process::exit(0),
            Err(_) => std::process::exit(2),
        };
        if let Some(callback) = msg["reply"].as_u64() {
            let result = match msg["error"].as_str() {
                Some(reason) if msg["error_kind"] == "timeout" => {
                    Err(io::Error::new(io::ErrorKind::TimedOut, reason.to_owned()).into())
                }
                Some(reason) if msg["error_kind"] == "rate_limited" => {
                    Err(ModelRateLimited(reason.to_owned()).into())
                }
                Some(reason) => Err(reason.to_owned().into()),
                None => Ok(msg["value"].clone()),
            };
            bridge.reply(callback, result);
            continue;
        }
        let Some(id) = msg["id"].as_u64() else {
            continue;
        };
        let result: Result<Option<Value>> = (|| {
            scheduler.health()?;
            match msg["method"].as_str() {
                Some("metrics") => Ok(Some(json!(scheduler.metrics(&session)?))),
                Some("watch") => {
                    let after = msg["after"].as_u64().ok_or("missing activity generation")?;
                    watch
                        .try_send((id, after))
                        .map_err(|_| "change waiter busy")?;
                    Ok(None)
                }
                Some("recheck") => {
                    review
                        .try_send((id, serde_json::from_value(msg)?))
                        .map_err(|_| "receipt review queue busy")?;
                    Ok(None)
                }
                _ => {
                    let ctx = serde_json::from_value(msg["context"].clone())?;
                    Ok(Some(commands::run(
                        &mut session,
                        &scheduler,
                        &ctx,
                        serde_json::from_value(msg)?,
                    )?))
                }
            }
        })();
        if let Some(result) = result.transpose()
            && respond(id, result).is_err()
        {
            std::process::exit(2);
        }
    }
}

fn main() {
    let mut input = io::stdin().lock();
    let result = (|| {
        let config = frame(&mut input)?.ok_or("missing SDK configuration")?;
        serve(&mut input, serde_json::from_value(config)?)
    })();
    if let Err(error) = result {
        let _ = respond(0, Err(error));
        std::process::exit(1);
    }
}
