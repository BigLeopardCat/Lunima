use super::*;
use lunima_core::{
    Action, Control, ControlReceipt, Database, Decision, FirstDispatchTiming, Grant,
    Host as ToolHost, Kernel, Model, Runtime, Snapshot, TaskContext,
};
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

const CALL_BUDGET: usize = 4;
const CANCEL_GOAL: &str = "Plan a fictional six-stop train trip, 08:00 to 16:00. Allow 35 minutes of travel between stops, at least 30 minutes at each stop, and 45 minutes for lunch. Give a timetable and briefly check its constraints in under 120 words.";
const ORIGINAL_GOAL: &str = "Schedule a fictional book fair from 13:00 to 16:00. There are three authors, each with a 35-minute reading and a 10-minute break. Include a shared discussion and check the schedule. Use fewer than 120 words.";
const REVISED_GOAL: &str = "The book fair moved online. Give one short invitation for the three authors. No timetable is needed.";
const SIBLING_GOAL: &str =
    "Write one short sign directing visitors to a fictional museum's map desk.";

struct Attempt {
    task: String,
    version: i64,
    transport_id: String,
}

struct LiveModel {
    provider: Provider,
    profile: Profile,
    model: String,
    requests: AtomicUsize,
    entered: mpsc::Sender<Attempt>,
}

impl LiveModel {
    fn open(
        root: &Path,
        model: String,
        profile: Profile,
    ) -> Result<(Arc<Self>, mpsc::Receiver<Attempt>)> {
        let (entered, starts) = mpsc::channel();
        Ok((
            Arc::new(Self {
                provider: Provider::new(root.into())?,
                profile,
                model,
                requests: AtomicUsize::new(0),
                entered,
            }),
            starts,
        ))
    }
}

impl Model for LiveModel {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if let Some(receipt) = task.observations.last() {
            return Ok(Decision::Complete(receipt.output.clone()));
        }
        if self.requests.fetch_add(1, Ordering::SeqCst) >= CALL_BUDGET {
            return Err("live evaluation request budget exhausted".into());
        }
        let payload = Completion {
            model: &self.model,
            messages: vec![WireMessage {
                role: "user",
                content: Content::Text(task.goal.as_str().into()),
            }],
            stream: false,
            tools: None,
        };
        let transport_id = Uuid::new_v4().to_string();
        self.entered.send(Attempt {
            task: task.id.clone(),
            version: task.version,
            transport_id: transport_id.clone(),
        })?;
        let answer = diag::with_context(&task.id, Some(&transport_id), || {
            self.provider
                .send_completion(&self.profile, &task.id, payload, None, false, false)
        })?;
        Ok(Decision::Act(Action {
            tool: "echo".into(),
            resource: "synthetic".into(),
            input: answer,
        }))
    }
}

struct Echo;
impl ToolHost for Echo {
    fn execute(&self, _: &str, action: &Action) -> Result<String> {
        Ok(action.input.clone())
    }
}

struct Job {
    context: TaskContext,
    id: String,
}
impl Job {
    fn submit(kernel: &mut Kernel, conversation: &str, goal: &str) -> Result<Self> {
        let context = TaskContext {
            tenant: "live-evaluation".into(),
            subject: "fixture".into(),
            agent: "model-probe".into(),
            conversation: conversation.into(),
        };
        let grant = Grant {
            tool: "echo".into(),
            resource: "synthetic".into(),
        };
        let id = kernel.submit_in_context(&context, "submit", goal, &[grant])?;
        Ok(Self { context, id })
    }

    fn control(&self, kernel: &mut Kernel, change: Control) -> Acknowledgment {
        let requested_at_ms = unix_ms();
        let started = Instant::now();
        let receipt = kernel.control_in_context(&self.context, &self.id, "adjust", 1, change);
        Acknowledgment {
            elapsed_us: started.elapsed().as_micros(),
            acknowledged_at_ms: unix_ms(),
            requested_at_ms,
            receipt: receipt.ok(),
        }
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[derive(Serialize)]
struct Acknowledgment {
    requested_at_ms: u64,
    acknowledged_at_ms: u64,
    elapsed_us: u128,
    receipt: Option<ControlReceipt>,
}

// The production transport timer runs from building the HTTP request through response headers
// or a send failure. Core scheduling and body decoding happen outside this interval.
#[derive(Deserialize, Serialize)]
struct Transport {
    http_status: Option<u16>,
    status: String,
    timestamp_ms: u64,
    elapsed_ms: u64,
}
impl Transport {
    fn start_ms(&self) -> u64 {
        self.timestamp_ms.saturating_sub(self.elapsed_ms)
    }
    fn contains(&self, ack: &Acknowledgment) -> bool {
        self.start_ms() <= ack.requested_at_ms && ack.acknowledged_at_ms < self.timestamp_ms
    }
    fn overlap_ms(&self, other: &Self) -> u64 {
        self.timestamp_ms
            .min(other.timestamp_ms)
            .saturating_sub(self.start_ms().max(other.start_ms()))
    }
}

fn transport(root: &Path, id: &str) -> Result<Transport> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let query = serde_json::from_value(json!({"domain":"model","identifier":id}))?;
        let page = serde_json::to_value(diag::read(root, query)?)?;
        if let Some(row) = page["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| {
                row["operation_id"] == id
                    && row["event"] == "model_transport"
                    && row["elapsed_ms"].is_number()
            })
        {
            return Ok(serde_json::from_value(row.clone())?);
        }
        if Instant::now() >= deadline {
            return Err("missing model transport diagnostic for this synthetic attempt".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Serialize)]
struct Sample {
    conversation: String,
    task: String,
    timing: FirstDispatchTiming,
    transport: Transport,
    dispatches: usize,
    receipts: usize,
}

impl Sample {
    fn read(root: &Path, kernel: &Kernel, job: &Job, attempt: Attempt) -> Result<Self> {
        let timing = kernel.first_dispatch_timing_in_context(
            &job.context,
            &job.id,
            Some(attempt.version),
        )?;
        let events = kernel.trace_in_context(&job.context, &job.id, 0, 100)?;
        let count = |kind: &str| {
            events
                .iter()
                .filter(|e| e.version == Some(attempt.version) && e.kind == kind)
                .count()
        };
        Ok(Self {
            conversation: job.context.conversation.clone(),
            task: attempt.task,
            timing,
            transport: transport(root, &attempt.transport_id)?,
            dispatches: count("dispatched"),
            receipts: count("observed"),
        })
    }

    fn matches_delivery(&self, deliver: bool) -> bool {
        let outcome_matches = match (
            self.transport.http_status,
            self.timing.model_outcome.as_deref(),
        ) {
            (Some(200..=299), Some("returned")) => true,
            (Some(429), Some("rate_limited")) => !deliver,
            _ => false,
        };
        outcome_matches
            && self.dispatches == usize::from(deliver)
            && self.receipts == usize::from(deliver)
    }
}

#[test]
#[ignore = "four synthetic requests to the explicitly configured desktop model"]
fn assess_live_model_pressure() -> Result<()> {
    let (model, profile, report) = eval::configured()?;
    let temp = tempfile::tempdir()?;
    let store = Database::sqlite(temp.path().join("tasks.sqlite"));
    let mut kernel = Kernel::open_database(&store)?;
    let cancelled = Job::submit(&mut kernel, "cancel", CANCEL_GOAL)?;
    let revised = Job::submit(&mut kernel, "revise", ORIGINAL_GOAL)?;
    let (adapter, starts) = LiveModel::open(temp.path(), model.clone(), profile)?;
    let runtime = Runtime::start(&store, adapter, Arc::new(Echo), 2)?;
    let scheduler = runtime.handle();
    let mut attempts = vec![
        starts.recv_timeout(Duration::from_secs(30))?,
        starts.recv_timeout(Duration::from_secs(30))?,
    ];
    let sibling = Job::submit(&mut kernel, "sibling", SIBLING_GOAL)?;
    scheduler.wake();
    // The controller samples occupied workers after the requests have had time to enter send().
    // The transport observations below verify the actual overlap on this run.
    thread::sleep(Duration::from_millis(100));
    let during = scheduler.metrics(&kernel)?;
    let cancel_ack = cancelled.control(&mut kernel, Control::Cancel);
    let revise_ack = revised.control(
        &mut kernel,
        Control::Revise {
            goal: REVISED_GOAL.into(),
        },
    );
    scheduler.wake();

    let jobs = [&cancelled, &revised, &sibling];
    let deadline = Instant::now() + Duration::from_secs(255);
    let final_states = loop {
        scheduler.health()?;
        let mut settled = true;
        let mut states = Vec::new();
        for job in jobs {
            let state = kernel.snapshot_in_context(&job.context, &job.id)?.state;
            settled &= matches!(state.as_str(), "completed" | "cancelled" | "failed")
                && !scheduler.is_processing(&job.id);
            states.push(state);
        }
        if settled {
            break states;
        }
        if Instant::now() >= deadline {
            return Err("live workload did not settle".into());
        }
        thread::sleep(Duration::from_millis(50));
    };

    let after = scheduler.metrics(&kernel)?;
    drop(runtime);
    attempts.extend(starts.try_iter());
    let mut samples = Vec::new();
    for attempt in attempts {
        let job = jobs
            .into_iter()
            .find(|j| j.id == attempt.task)
            .ok_or("unknown task")?;
        samples.push(Sample::read(temp.path(), &kernel, job, attempt)?);
    }
    let old = |id: &str| {
        samples
            .iter()
            .find(|s| s.task == id && s.timing.version == 1)
    };
    let cancel_call = old(&cancelled.id).ok_or("missing first cancel attempt")?;
    let old_call = old(&revised.id).ok_or("missing first revision attempt")?;
    let overlap_ms = cancel_call.transport.overlap_ms(&old_call.transport);
    let rate_limited_requests = samples
        .iter()
        .filter(|s| s.transport.http_status == Some(429))
        .count();
    let passed = samples.len() == CALL_BUDGET
        && during.model_slots == 2
        && during.queued >= 1
        && overlap_ms > 0
        && cancel_call.transport.contains(&cancel_ack)
        && old_call.transport.contains(&revise_ack)
        && cancel_ack
            .receipt
            .as_ref()
            .is_some_and(|r| r.state == "cancelled")
        && revise_ack.receipt.as_ref().is_some_and(|r| r.version == 2)
        && final_states == ["cancelled", "completed", "completed"]
        && after.tool_calls == 2
        && samples.iter().all(|s| {
            s.matches_delivery(
                s.task == sibling.id || (s.task == revised.id && s.timing.version == 2),
            )
        });
    fs::write(
        &report,
        serde_json::to_vec_pretty(&json!({
            "suite":"live-model-pressure-v1", "passed":passed, "model":model, "store":"sqlite",
            "request_budget":CALL_BUDGET, "rate_limited_requests":rate_limited_requests, "overlap_to_headers_ms":overlap_ms,
            "during_calls":during, "after_calls":after, "cancel":cancel_ack, "revise":revise_ack, "calls":samples,
            "states":{"cancel":final_states[0],"revise":final_states[1],"sibling":final_states[2]}
        }))?,
    )?;
    assert!(passed, "see the synthetic live-model pressure report");
    Ok(())
}

#[test]
fn loopback_429_after_cancel_retains_its_model_outcome_without_dispatching() -> Result<()> {
    use std::{io::Write, net::TcpListener};

    let temp = tempfile::tempdir()?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let model = "local-quota".to_owned();
    let profile = Profile {
        name: "Loopback".into(),
        base_url: format!("http://{}/v1/", listener.local_addr()?),
        key: String::new(),
        models: vec![model.clone()],
    };
    let (on_wire, entered) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let server = thread::spawn(move || -> Result<()> {
        let (mut stream, _) = listener.accept()?;
        super::attachment_test::read_request(&mut stream)?;
        on_wire.send(())?;
        gate.recv_timeout(Duration::from_secs(10))?;
        stream.write_all(
            b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
        Ok(())
    });
    let store = Database::sqlite(temp.path().join("tasks.sqlite"));
    let mut kernel = Kernel::open_database(&store)?;
    let job = Job::submit(&mut kernel, "cancel", CANCEL_GOAL)?;
    let (adapter, starts) = LiveModel::open(temp.path(), model, profile)?;
    let runtime = Runtime::start(&store, adapter, Arc::new(Echo), 1)?;
    entered.recv_timeout(Duration::from_secs(10))?;
    let ack = job.control(&mut kernel, Control::Cancel);
    resume.send(())?;
    server.join().unwrap()?;
    drop(runtime);
    let attempts: Vec<_> = starts.try_iter().collect();
    let [attempt]: [Attempt; 1] = attempts
        .try_into()
        .map_err(|_| "expected one upstream attempt")?;
    let sample = Sample::read(temp.path(), &kernel, &job, attempt)?;
    assert_eq!(ack.receipt.unwrap().state, "cancelled");
    assert_eq!(
        kernel.snapshot_in_context(&job.context, &job.id)?.state,
        "cancelled"
    );
    assert_eq!(sample.transport.http_status, Some(429));
    assert_eq!(sample.timing.model_outcome.as_deref(), Some("rate_limited"));
    assert!(sample.matches_delivery(false));
    assert!(!sample.matches_delivery(true));
    Ok(())
}
