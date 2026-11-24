# Consent for proactive contact

English · [简体中文](initiative.zh-CN.md)

A host may remember that a person wants to hear about a topic, check a source when new data arrives, and put a finding in the original conversation. The host authenticates the person, records their choice and supplies the research tools. A model can judge the evidence in a scheduled check, and a trusted host can submit evidence it has already acquired. Core checks consent and evidence when it commits the inbox event.

## Register an interest

An interest belongs to one tenant, subject, conversation, agent and topic. Read its current revision before presenting an edit. Pass that revision when saving to avoid overwriting a newer decision.

```python
from lunima import ContactPolicy, Grant, Interest, QuietHours

current = await runtime.interest(context, "remote-roles")
saved = await runtime.set_interest(
    context,
    "remote-roles",
    Interest(
        "Check the public directory for new remote engineering roles with EU hours.",
        [Grant("directory.read", "public")],
        ContactPolicy(
            minimum_interval_ms=86_400_000,
            quiet_hours=QuietHours(22 * 60, 7 * 60, utc_offset_minutes=120),
        ),
    ),
    expected_revision=current["revision"],
)
await runtime.schedule_interest(
    context,
    "remote-roles",
    revision=saved["revision"],
    event_id="directory-update-481",
    due_at_ms=due_at_ms,
)
```

Use a stable event ID and UTC Unix milliseconds. Retrying that ID with its original revision and deadline returns its existing occurrence. A late restart catches up. Hours use a fixed UTC offset, starting at the inclusive minute and ending at the exclusive minute. A host using an IANA time zone updates the policy when its offset changes. Provide narrowly scoped read tools. A tool described as a write and the reserved `conversation.notify` permission cannot be dispatched by a private check. Hosts remain responsible for the actual effects of their callbacks, including tools without effect metadata.

The model reads the source first. To keep a check private, return `Decision.conclude()`. A useful finding returns, for example, `Decision.conclude(finding="listing-481-v2", message="The listing now includes the EU shift.", observation=0)`. The observation must exist in the current task version. Assign a stable key to the underlying finding. Core also compares the producing tool, resource and exact output bytes, so different queries yielding identical evidence cannot notify twice. Normalize volatile fields, such as query timestamps, in the host's read result.

## Record evidence acquired by the host

With SDK 0.3.2 and Core 0.4.2, a trusted host can record evidence from an authenticated source event or a read it has already performed. Resolve the `Context` from the host's authenticated tenant, subject, conversation and agent. Pass the current interest revision and a stable event ID. The observation's tool and resource must match a saved grant exactly. Use a distinct event ID for this check if the host has already scheduled another check for the same interest.

```python
receipt = await runtime.record_interest_observation(
    context,
    "remote-roles",
    revision=saved["revision"],
    event_id="directory-update-482",
    observation={
        "action": {
            "tool": "directory.read",
            "resource": "public",
            "input": "listing 482",
        },
        "output": "Listing 482 now includes the EU shift.",
    },
    finding={
        "key": "listing-482-v2",
        "message": "Listing 482 now supports European hours.",
        "observation": 0,
    },
)
```

This host API records one `Observation` and an optional `Finding`. Use `observation=0` in the finding to cite the supplied evidence. Omit the finding to record a private `no_finding` decision. Core completes the check and records its receipt in one transaction, applying the same duplicate, quiet-hour and contact interval rules as a scheduled check. No model or tool is invoked. The method is available to the trusted application and has no model or MCP tool entry point.

An exact retry returns the same receipt and task, including after a restart or withdrawal. Reusing the event ID with a different revision, observation or finding raises `Conflict`. A new event requires active consent at the supplied revision.

## Read or withdraw

```python
receipt = await runtime.contact_receipt(context, "remote-roles", "directory-update-481")
await runtime.set_interest(context, "remote-roles", None, expected_revision=saved["revision"])
```

The receipt identifies the task, interest revision, decision time and evidence observation index. During execution its decision follows the occurrence or task state. Completed checks report `published`, `no_finding`, `duplicate_evidence`, `duplicate_finding`, `quiet_hours` or `minimum_interval`. Suppressed checks finish privately. A later event can recheck the source. Withdrawal records `revoked` on outstanding checks, while editing consent records `policy_changed`. An already published event keeps its original receipt. Individual occurrence cancellation records `cancelled`. If a callback was already running, withdrawing consent prevents its result from publishing.

`Runtime.inbox(context)` returns the authenticated subject's inbox across their conversations in one tenant. Each `finding_published` event identifies the originating conversation and agent. Operating-system notifications and third-party delivery are host decisions. Rust exposes the same operations on `Kernel`, including `record_interest_observation`. Wake the scheduler with `wake_follow_ups()` after scheduling or editing consent from Rust.

## Reproduce the acceptance tests

Run the contract suite from the repository root in an environment with the candidate wheel installed.

```console
python -I -m unittest discover -v -s sdk/python/tests -p test_initiative.py
```

The tests use temporary SQLite by default. Set `LUNIMA_TEST_DATABASE_URL` to an isolated PostgreSQL database to exercise the same host API. The output includes the test names, results and elapsed time.

For the independent live behavior sample on Windows, run this from a Visual Studio developer shell. Set the model and workspace to an authorized local desktop profile. The test uses the desktop provider's HTTP transport and synthetic inputs. The report contains the assistant's decisions and source references.

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path target) 'initiative-eval/controlled-contact.json'
cargo test --locked -p lunima-desktop assess_controlled_contact -- --ignored
```

The five cases cover an ambiguous destination, a delivery deadline, a new verified listing, repeated evidence and withdrawn consent. The offline contract tests exercise actual publication and suppression. The live sample evaluates one configured model's judgments on these cases.

For an in-place Windows upgrade, preserve the previous release's rendered NSIS directory, desktop binary and wheel installation. Commit `12a42835c6a712662363b72acd369c4d290511d7` contains the 0.6.2 baseline. Building it in a separate checkout with `npm run desktop:package` under `apps/desktop` produces `target/release/nsis/x64` and `target/release/lunima-desktop.exe`. Build the candidate the same way in the current checkout. Use the paths from your baseline checkout when running the isolated fixture from the repository root.

```powershell
./apps/desktop/tests/upgrade.ps1 -PreviousSource ./target/upgrade-from-0.6.2/x64 -PreviousBinary ./target/upgrade-from-0.6.2/lunima-desktop.exe -PreviousSdkPython ./target/qq-acceptance-sdk/Scripts/python.exe -Report ./target/initiative-eval/desktop-upgrade.json
```

The old wheel provisions an approval policy in a temporary workspace. The old desktop submits three independent tasks. After the installer replaces the running executor, the new desktop answers the original pending question, approves the exact saved action once and rechecks a simulated billable request whose response was lost. The provider's ledger verifies the charge count. The test also checks the saved chat, model profile, connections and installation path.
