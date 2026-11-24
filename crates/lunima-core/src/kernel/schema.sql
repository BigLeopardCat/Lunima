CREATE TABLE IF NOT EXISTS tasks (
    /* insertion order */
    id TEXT PRIMARY KEY, command TEXT UNIQUE NOT NULL,
    submission TEXT NOT NULL, goal TEXT NOT NULL, grants TEXT NOT NULL,
    version BIGINT NOT NULL DEFAULT 1, state TEXT NOT NULL,
    observations TEXT NOT NULL DEFAULT '[]', artifact TEXT, problem TEXT);

CREATE TABLE IF NOT EXISTS events (
    task TEXT NOT NULL REFERENCES tasks(id), sequence BIGINT NOT NULL,
    kind TEXT NOT NULL, detail TEXT NOT NULL, PRIMARY KEY(task,sequence));

CREATE TABLE IF NOT EXISTS actions (
    /* insertion order */
    operation TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id),
    version BIGINT NOT NULL, action TEXT NOT NULL, output TEXT);

CREATE TABLE IF NOT EXISTS checkpoints (
    task TEXT PRIMARY KEY REFERENCES tasks(id), tool TEXT NOT NULL,
    proposed_version BIGINT, proposal TEXT, released BIGINT NOT NULL DEFAULT 0);

CREATE TABLE IF NOT EXISTS controls (
    command TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id),
    request TEXT NOT NULL, receipt TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS receipt_reviews (
    operation TEXT PRIMARY KEY REFERENCES actions(operation), evidence TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS deliveries (
    id TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id), version BIGINT NOT NULL,
    artifact TEXT NOT NULL, action TEXT NOT NULL, purpose TEXT NOT NULL, required BIGINT NOT NULL,
    state TEXT NOT NULL, actor TEXT, executor TEXT REFERENCES tasks(id), UNIQUE(task,version));

CREATE INDEX IF NOT EXISTS deliveries_executor ON deliveries(executor);

CREATE TABLE IF NOT EXISTS delivery_requirements (
    task TEXT NOT NULL REFERENCES tasks(id),version BIGINT NOT NULL,
    tool TEXT NOT NULL,resource TEXT NOT NULL,PRIMARY KEY(task,version));

CREATE INDEX IF NOT EXISTS tasks_ready_state ON tasks(state) WHERE state IN ('accepted','running');

CREATE INDEX IF NOT EXISTS actions_pending ON actions(task,version) WHERE output IS NULL;

CREATE TABLE IF NOT EXISTS task_context (
    task TEXT PRIMARY KEY REFERENCES tasks(id), tenant TEXT NOT NULL, subject TEXT NOT NULL,
    conversation TEXT NOT NULL, agent TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS task_context_scope ON task_context(tenant,subject,conversation,agent);

CREATE TABLE IF NOT EXISTS conversation_messages (
    turn TEXT PRIMARY KEY REFERENCES tasks(id), source_task TEXT NOT NULL REFERENCES tasks(id),
    operation TEXT NOT NULL UNIQUE, received_at_ms BIGINT NOT NULL);
CREATE INDEX IF NOT EXISTS conversation_messages_source ON conversation_messages(source_task);

CREATE TABLE IF NOT EXISTS input_requests (
    /* insertion order */
    id TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id), version BIGINT NOT NULL,
    question TEXT NOT NULL, reply TEXT,
    state TEXT NOT NULL CHECK (state IN ('pending','answered','withdrawn')));

CREATE INDEX IF NOT EXISTS input_requests_version ON input_requests(task,version);
CREATE UNIQUE INDEX IF NOT EXISTS input_requests_pending ON input_requests(task) WHERE state='pending';

CREATE TABLE IF NOT EXISTS approval_policies (
    tenant TEXT NOT NULL, subject TEXT NOT NULL, revision BIGINT NOT NULL,
    PRIMARY KEY(tenant,subject));
CREATE TABLE IF NOT EXISTS approval_rules (
    tenant TEXT NOT NULL, subject TEXT NOT NULL, tool TEXT NOT NULL, resource TEXT NOT NULL,
    PRIMARY KEY(tenant,subject,tool,resource),
    FOREIGN KEY(tenant,subject) REFERENCES approval_policies(tenant,subject));
CREATE TABLE IF NOT EXISTS action_approvals (
    id TEXT PRIMARY KEY, task TEXT NOT NULL REFERENCES tasks(id), version BIGINT NOT NULL,
    action TEXT NOT NULL, policy_revision BIGINT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending','approved','declined','dispatched','withdrawn')));
CREATE UNIQUE INDEX IF NOT EXISTS action_approvals_open ON action_approvals(task,version)
    WHERE state IN ('pending','approved','declined');
CREATE INDEX IF NOT EXISTS action_approvals_state ON action_approvals(task,version,state);

CREATE TABLE IF NOT EXISTS follow_ups (
    event_key TEXT PRIMARY KEY NOT NULL, due_at_ms BIGINT NOT NULL,
    goal TEXT NOT NULL, grants TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('scheduled','cancelled','fired')),
    task TEXT UNIQUE REFERENCES tasks(id),
    CHECK ((state='fired' AND task IS NOT NULL) OR (state<>'fired' AND task IS NULL)));
CREATE INDEX IF NOT EXISTS follow_ups_due ON follow_ups(due_at_ms) WHERE state='scheduled';

CREATE TABLE IF NOT EXISTS task_timers (
    task TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE, version BIGINT NOT NULL,
    timer_key TEXT NOT NULL, due_at_ms BIGINT NOT NULL, elapsed_at_ms BIGINT,
    PRIMARY KEY(task,version,timer_key));
CREATE UNIQUE INDEX IF NOT EXISTS task_timers_pending ON task_timers(task,version) WHERE elapsed_at_ms IS NULL;
CREATE INDEX IF NOT EXISTS task_timers_due ON task_timers(due_at_ms) WHERE elapsed_at_ms IS NULL;

CREATE TABLE IF NOT EXISTS tool_feedback (
    task TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE, version BIGINT NOT NULL,
    feedback TEXT NOT NULL, PRIMARY KEY(task,version));

CREATE TABLE IF NOT EXISTS task_limits (
    task TEXT PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    original TEXT NOT NULL, policy TEXT NOT NULL, held TEXT);
CREATE INDEX IF NOT EXISTS actions_task_id ON actions(task);
CREATE TABLE IF NOT EXISTS first_model_calls (
    task TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE, version BIGINT NOT NULL,
    worker_started_at_ms BIGINT, started_at_ms BIGINT, finished_at_ms BIGINT, elapsed_ms BIGINT, outcome TEXT,
    PRIMARY KEY(task,version));

CREATE TABLE IF NOT EXISTS agent_requests (
    child TEXT PRIMARY KEY REFERENCES tasks(id), parent TEXT NOT NULL REFERENCES tasks(id),
    version BIGINT NOT NULL, pending BIGINT NOT NULL, question TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS agent_requests_parent ON agent_requests(parent,version,pending);
CREATE INDEX IF NOT EXISTS agent_requests_waiting ON agent_requests(parent) WHERE pending=1;
CREATE TABLE IF NOT EXISTS urgent_tasks (task TEXT PRIMARY KEY REFERENCES tasks(id));
CREATE TABLE IF NOT EXISTS task_progress (
    task TEXT PRIMARY KEY REFERENCES tasks(id), version BIGINT NOT NULL, text TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS inbox_events (
    /* insertion order */
    task TEXT NOT NULL, sequence BIGINT NOT NULL, seen BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY(task,sequence), FOREIGN KEY(task,sequence) REFERENCES events(task,sequence));

CREATE TABLE IF NOT EXISTS agent_memories (
    tenant TEXT NOT NULL, subject TEXT NOT NULL, agent TEXT NOT NULL,
    topic TEXT NOT NULL, name TEXT NOT NULL, revision BIGINT NOT NULL,
    value TEXT, source_conversation TEXT NOT NULL, source_task TEXT NOT NULL REFERENCES tasks(id),
    PRIMARY KEY(tenant,subject,agent,topic,name));
CREATE TABLE IF NOT EXISTS conversation_memories (
    tenant TEXT NOT NULL, subject TEXT NOT NULL, agent TEXT NOT NULL,
    topic TEXT NOT NULL, name TEXT NOT NULL, revision BIGINT NOT NULL,
    value TEXT, source_conversation TEXT NOT NULL, source_task TEXT NOT NULL REFERENCES tasks(id),
    PRIMARY KEY(tenant,subject,agent,source_conversation,topic,name));
CREATE TABLE IF NOT EXISTS memory_receipts (
    entry TEXT NOT NULL, command TEXT NOT NULL, fingerprint TEXT NOT NULL, revision BIGINT NOT NULL,
    PRIMARY KEY(entry,command));

CREATE TABLE IF NOT EXISTS background_checks (
    event_key TEXT PRIMARY KEY REFERENCES follow_ups(event_key), task TEXT UNIQUE REFERENCES tasks(id),
    published BIGINT NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS published_findings (
    scope TEXT NOT NULL, finding TEXT NOT NULL, task TEXT NOT NULL REFERENCES tasks(id),
    PRIMARY KEY(scope,finding));

CREATE TABLE IF NOT EXISTS interests (
    scope TEXT PRIMARY KEY, revision BIGINT NOT NULL, settings TEXT, last_contact_ms BIGINT);
CREATE TABLE IF NOT EXISTS interest_checks (
    event_key TEXT PRIMARY KEY REFERENCES follow_ups(event_key) ON DELETE CASCADE,
    scope TEXT NOT NULL REFERENCES interests(scope) ON DELETE CASCADE, revision BIGINT NOT NULL,
    decided_at_ms BIGINT, decision TEXT, evidence TEXT, observation_index BIGINT);
CREATE INDEX IF NOT EXISTS interest_checks_pending ON interest_checks(scope) WHERE decision IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS interest_checks_published ON interest_checks(scope,evidence) WHERE decision='published';

CREATE TABLE IF NOT EXISTS task_plans (
    task TEXT NOT NULL REFERENCES tasks(id), version BIGINT NOT NULL, revision BIGINT NOT NULL,
    plan TEXT NOT NULL, PRIMARY KEY(task,version,revision));

CREATE TABLE IF NOT EXISTS task_steering (
    task TEXT NOT NULL REFERENCES tasks(id), version BIGINT NOT NULL, feedback TEXT NOT NULL,
    PRIMARY KEY(task,version));
CREATE TABLE IF NOT EXISTS overlap_actions (operation TEXT PRIMARY KEY REFERENCES actions(operation));
CREATE TABLE IF NOT EXISTS steering_barriers (
    operation TEXT PRIMARY KEY REFERENCES actions(operation), task TEXT NOT NULL REFERENCES tasks(id));
CREATE INDEX IF NOT EXISTS steering_barriers_task ON steering_barriers(task);
