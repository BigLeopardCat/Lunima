# Core 0.4 and SDK 0.3 host acceptance

English · [简体中文](host-validation.zh-CN.md)

These checks exercise the installed Python distribution, the Windows desktop and an independently operated Linux web host. The runtime topology is one scheduler owner per task database. Reported latency includes only the stages named for each workload.

## SDK 0.3.1 model pressure and upgrade

The blog operator built the Linux wheel from `9ff507a` and ran the same synthetic HTTP workload on SQLite and PostgreSQL. Each store observed ten requests, five HTTP 200s and five HTTP 429s, with two requests in flight at peak. After a five-second cooldown and an offline restart, the transiently limited task retried under its original ID and goal version after 5.054 s on SQLite and 5.416 s on PostgreSQL. It produced one tool receipt. A second 429 exhausted the other task's allowance with zero tool calls. The Windows hosted sample observed four HTTP 200s. The production blog runs a local support worker and contributed the independent replay. [Verified runtime source](https://github.com/BigLeopardCat/Lunima/commit/9ff507a4989ededd89b3e1b11748cb5e6205ea4d) · [Per-stage timings and reproduction](../sdk/python/docs/observability.md#slow-model-calls-and-rate-limits)

SDK 0.3.1 recovered the 0.2.0 pending approval and the uncertain write using their original IDs, with one attempt and one business entry for the uncertain operation. The 0.3.0 SQLite upgrade preserved task IDs and all three historical first-call outcomes (`returned`, `timeout`, `error`). When copying a live SQLite task database, use the online backup API, available in Python as `sqlite3.Connection.backup`. The operator found committed rows still in the WAL when copying the main file alone. The Linux reports include `pressure-summary.json`, `recovery-0.2-to-0.3.1.json` and `timing-0.3.0-to-0.3.1.json`. [SQLite online backup](https://www.sqlite.org/backup.html)

| Verified 0.3.1 artifact | SHA-256 |
| --- | --- |
| `lunima-0.3.1-py3-none-win_amd64.whl` | `e52b22b20e74d568d4abc85fec115b6188533cb134e562613032e0a1154d551e` |
| `lunima-0.3.1-py3-none-manylinux_2_39_x86_64.whl` | `745da4cad3a521b523e59e75c507757f7e3af28513aedd578529b9cf96b1e6c8` |
| `lunima-0.3.1.tar.gz` | `70f457eaa1dabe5feca3980b0d5f1dc2ea842a6080098b6d285eaaea7eba7942` |

## Contracts exercised

| Contract | Acceptance result |
| --- | --- |
| Structured tools | A ledger read exposes the coverage of its receipt. An independent label writer returns a JSON Pointer for an invalid field before approval or dispatch. The corrected write executes once. Rust registration, Python callbacks and an MCP stdio provider expose the same argument contract. An uncertain write is looked up using its original operation ID. [Provider checks](../sdk/python/tests/test_tool_contract.py) · [MCP checks](../sdk/python/tests/test_mcp.py) |
| In-task waiting | A one-slot scheduler finishes a sibling while the first task waits. After a process kill and an overdue restart, the first task has its original ID, goal version, plan and observations. It records one elapsed event. Cancellation and replacement withdraw old timers on SQLite and PostgreSQL. [Rust crash test](../crates/lunima-core/tests/follow_ups/task_timer.rs) · [Python host tests](../sdk/python/tests/test_runtime.py) |
| Metrics and limits | With two workers, eight clients and 32 mixed tasks, first-dispatch P95 was 260 ms on SQLite and 459 ms on loopback PostgreSQL. Admission to first worker entry was 252 ms and 406 ms respectively. Each backend delivered 28 tasks, cancelled 4 and reached two simultaneous tool callbacks. These are separate percentile distributions from a Windows debug build. The scheduler policy was retained. [Stage measurements and commands](../sdk/python/docs/observability.md) |
| Context and retrieval | Corrected and forgotten evidence remains scoped across restart. Six operator-authored public questions reproduced zero search dispatches in the blog worker. The live search API ranked the expected article first for one raw question and for all six keyword rewrites. In a fixed 26-passage corpus, full-text ranked 5/6 first and BGE with pgvector ranked 4/6 first. Both reached 6/6 in the top three. No private tickets were used. [Per-query ranks and reproduction](../sdk/python/docs/retrieval.md) |
| Controlled initiative | The desktop provider called its configured `deepseek-v4.1-flash` model for five synthetic decisions. It requested a missing destination, suggested a feasible delivery option and selected contact for new matching evidence. Repeated evidence and withdrawn consent resulted in silence. Separate Core and SDK tests check actual publication, quiet hours, cooldown and revocation during a read. [Contact evaluation](../sdk/python/docs/initiative.md) |

## Install, upgrade and recover

The Windows 0.3.0 release wheel ran on Python 3.12.11 with MCP 2.3.0. SQLite and PostgreSQL 17.12 each passed 53 SDK tests with zero skips, including eight MCP client/server tests, followed by one independently run checkpoint recovery test per backend. The comparison used pgvector 0.8.7 in an isolated retrieval database. A second PostgreSQL database exercised full-text without the vector extension. The commands below run from the repository root after installing the matching wheel and extras. Provide the disposable retrieval databases described in the retrieval guide to exercise both optional index cases. [SDK installation](../sdk/python/README.md) · [Retrieval test setup](../sdk/python/docs/retrieval.md)

```console
python -I -m unittest discover -s sdk/python/tests -v
python -I scripts/test-host-checkpoint.py -v
python -I scripts/test-postgres.py --bin <postgres-bin-directory> --python-sdk
```

The Windows installer upgraded an isolated 0.6.2 installation to Desktop 0.6.3, with the old executor running. An open question resumed under its original ID. A pending approval produced zero dispatches before approval and one after. A simulated billable service had committed a write but lost the HTTP reply. After upgrade and recheck the task retained its original operation ID and waited for verification, with one charge in the provider ledger. The old uninstaller ran zero times. Chats, theme, model and integration settings survived. The fixture uses a separate installation identity and the release executable. [Desktop fixture and replay command](../sdk/python/docs/initiative.md#reproduce-the-acceptance-tests)

The independent blog operator preserved a synthetic SDK 0.2.0 SQLite database with an interrupted read, a pending approval and a committed external write whose reply was lost. The external attempt ledger lived in a separate PostgreSQL 16 database. Using an installed Linux 0.3.0 wheel on a copy, all three original submit IDs returned the same tasks. The read resumed, the original approval ID worked once, and the uncertain write was recovered from its original receipt. Each write produced one external attempt and one ledger entry. Stale-version commands and cross-account reads and approvals were rejected. The operator also exercised a malformed search, a corrected real public query for article 129, single-slot timed waiting, deadline catch-up and identity-scoped timing. [Integration candidate](https://github.com/BigLeopardCat/Lunima/commit/8ad2d6babf913bff15f8f0e73d8dd119450b3ba4) · [Independent blog worker](https://github.com/BigLeopardCat/Saudade-Blog/blob/ec2fdffabbf7494a5b72993270db47f205de7bc0/tools/support-worker/agent_worker.py)

The operator repeated the migration and public web contract with the final runtime commit `2423a8e`. They also opened actual SQLite and PostgreSQL 16 task databases created by the earlier 0.3 candidate. Original task IDs and timing records survived. Historical worker entry times remained null, while a new task recorded the actual worker start before model invocation and first dispatch. The operator retained `migration-old-command-result.json`, `web-contract-result.json`, `sqlite-timing-result.json` and `pg-timing-result.json` beside the tested Linux wheel in the server verification directory named after the full runtime commit.

For repeatable deployments create each virtual environment in its final release directory, install the wheel there and point the service at that interpreter. Keep the task database and the external receipt ledger at their persistent paths. The operator reproduced a startup failure after copying an installed environment whose native launcher referred to the old absolute interpreter path. [Deployment instructions](../sdk/python/README.md#installation)

## Verified artifacts

The SDK 0.3.0 runtime source is pinned at `2423a8e`. Desktop also includes `857eb16`, which serializes the first writes to the diagnostics database when the window and executor start together. Twenty cold-start repetitions preserved all 40 records from the two writers and the subsequent recovery entry. The Windows upgrade used the installer and executable below. The wheel and source archive passed strict package metadata checks. A wheel rebuilt from the source archive in a separate environment passed the three provider conformance tests and the host checkpoint restart test. [Runtime source](https://github.com/BigLeopardCat/Lunima/commit/2423a8e602801f27b46bf1add48875f51352bbf8) · [Desktop contention test](../crates/lunima-local/src/diagnostics/tests.rs)

| Artifact | SHA-256 from this run |
| --- | --- |
| `Lunima_0.6.3_x64-setup.exe` | `7ca8e6d607cf393fde66d8f504d8939089f1ea056d140d2edc411d783064e198` |
| Installed Windows executable | `fce474f944e0a3aabe886cc5f8ba3016a0b74e38ad877ea9b62d5fff1c573344` |
| `lunima-0.3.0-py3-none-win_amd64.whl` | `910d945d172dedc3e3f7927fba034f7d819918a8ff68b3495088c5bdda6d718e` |
| Blog host `lunima-0.3.0-py3-none-manylinux_2_39_x86_64.whl` | `a531f210a561a4f39e7c9c7f7ac26cbcb3833f2a1d9ac7c9c0c7bb53cd742fa2` |
| `lunima-0.3.0.tar.gz` | `0fc7870b95bd52a5a6da337fa0c092236dc61caab5b67e13c4faa7d022cbd381` |

## Earlier live web baseline

The blog operator measured its deployed SDK 0.2.0 worker with synthetic users, the actual blog HTTP backend, a SQLite task database and PostgreSQL for blog accounts and tickets. With eight slots and 64 clients, 160 inquiries finished in 17.87 s. Tool concurrency peaked at eight and answer P95 was 12.46 s. In a separate run 300 inquiries arrived at five per second, completed without duplicate replies and had answer P95 of 2.13 s. Killing the worker and its native child recovered 13 read-only inquiries. The production blog continues to run 0.2.0 independently of the upgrade acceptance run. [Blog implementation](https://github.com/BigLeopardCat/Saudade-Blog/commit/ec2fdffabbf7494a5b72993270db47f205de7bc0) · [Next validation work](roadmap.md#next-validation-work)
