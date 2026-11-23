# ADR 0002 · Scope of the first local workflow

English · [简体中文](0002-first-chain.zh-CN.md)

**Status.** The first runnable workflow adopted this design. The acceptance cases below cover that workflow. The first usable kernel has additional acceptance criteria.

## Implementation choices

The Cargo workspace includes `lunima-core`, `lunima-local` and the desktop application. `lunima-local` runs tasks through the public Core API, provides the local protocol and loads the document-comparison sample through the explicit `lunima demo-serve` entry point. The desktop executor uses the configured model API. The executor holds an exclusive file lock on the workspace and accepts newline-delimited JSON commands over `127.0.0.1`. It writes the port and a fresh session token to `endpoint.json` on startup. The workspace and endpoint belong to the same trusted OS user.

Core stores opaque goals, tool and resource grants, actions, observations and receipts. The sample host and its fixed model own document identifiers, comparison rules, prices and the language used to describe offline capabilities. The documented first task defines acceptance. If the material differs from the fixed input, the sample fails because its expected conclusion can no longer be supported. Output quality from a real model is evaluated separately.

Task submission and the acceptance event commit together. Command IDs are unique within the local, single-user workspace. Reusing an ID with different content or grants produces a conflict. One read transaction returns the task snapshot and its event cursor. The dispatch transaction rechecks grants, goal version and state, then persists the operation ID and parameters before calling the host. The observation and its event commit together. External calls do not hold database transactions.

The local executor defaults to two worker slots. Command connections run independently of tool workers, so different tasks can wait for receipts simultaneously while the client cancels one of them. Run `demo-serve --workers 1` to verify single-slot behavior.

## Recovery and limitations

The Windows desktop host uses Tauri 2, React, TypeScript and Vite. Its window uses the same local protocol as the CLI. Desktop starts a windowless workspace executor or reconnects to an existing one. The frontend queries state and submits decisions through the host. An idle executor blocks waiting for a client, the interface checks for changes through an event cursor, and document rendering loads on demand. Cross-platform windows and real models have separate acceptance cases.

The default sample saves drafts by operation UUID. It syncs a temporary file before renaming it. On recovery, the host checks the full content and returns the path to the original file. An alternative sample service assigns a new filename on every write and keeps a receipt mapping each operation ID to its artifact. The workspace records the service's write semantics separately, so loss of the receipt store preserves the original retry restrictions.

The process-level acceptance test starts a fresh workspace with `demo-serve --sample-append-only --sample-fault pause-after-save`. After persisting the draft and the tool receipt, the host publishes `after-save.json` and pauses. The test verifies that the operation result in SQLite is still empty, then terminates the executor. A normal restart in the same directory finds the original draft. Starting with `--sample-fault receipt-timeout` puts the task into a durable verification wait. Once receipt lookup works again, `recheck` retrieves the original receipt. The test counts actual draft files to detect duplicate writes. It exercises process termination. Power loss and durability of directory entries after a power failure require separate tests. [Recovery tests](../../crates/lunima-local/tests/recovery.rs)

The first workflow baseline had only goal version 1. Later implementations added SQLite tables for checkpoints and control receipts to support revision and cancellation. Existing task IDs, submission receipts and event cursors remain valid. [Version checks and late receipts](../task-lifecycle.md#pre-dispatch-checkpoint)

## Verification record

On 2026-11-22, `./scripts/check.ps1` passed formatting, Clippy and six integration tests on Windows with Rust 1.92.0 and bundled SQLite. One test ran the demo under Windows PowerShell 5.1 with a Chinese code page. Its temporary path included Chinese characters, spaces and `#`. It checked the draft displayed in the terminal, the file on disk, the sources section and the UTF-8 JSON.

A separate PowerShell 7 run of `./scripts/demo.ps1` produced a draft after the fixed model read both samples. The exported snapshot and eight events matched the database. Three tool receipts accounted for the two reads and one write. The draft was saved under the run's `drafts/` directory, with four source links resolved relative to the draft. Model quality, latency to the first read and model cost remain part of real-model evaluation.

After receipt reconciliation was added, the same Windows checks passed 16 integration tests, five of which exercised recovery. A new executor was also started against a copy of the previous database. The completed task retained its version 2 snapshot, cursor and draft path from before the upgrade.
