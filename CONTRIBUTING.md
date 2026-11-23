# Contributing to Lunima

English · [简体中文](CONTRIBUTING.zh-CN.md)

## Commits and reviews

Keep each commit focused on one change a reviewer can explain and verify. Include the regression coverage and usage notes affected by a behavior change. Update the relevant `Cargo.lock` when changing Rust dependencies.

Use English Conventional Commits for the subject, body, and footers, including `BREAKING CHANGE:`. Write the subject as an imperative using `type(scope): description`. The scope is optional. Apply the same convention to the final message of a squash merge.

```text
fix(demo): decode client output as UTF-8

Read native stdout as UTF-8 so Windows PowerShell can parse the task
receipt when the console uses a different code page.
```

Use `feat` for features and `fix` for bug fixes. Other common types are `test`, `docs`, `refactor`, and `ci`. An example without a scope is `docs: explain how to reconnect after a restart`.

In the pull request, describe how the behavior is triggered, what the user sees, and the checks you actually ran. Include a reproducing input for a bug. Changes to task semantics, persistence, or permissions should update the corresponding contract or architecture decision record in the same change. [Task lifecycle](docs/task-lifecycle.md)

## Documentation languages

English is the primary documentation language. Keep the English page at its conventional path (for example, `README.md`) and its Simplified Chinese counterpart next to it (`README.zh-CN.md`). Include a language switch under both titles. Link to the reader’s language when a translation exists. Keep the two versions aligned when commands, APIs, runtime contracts, or acceptance criteria change. Preserve exact fixture inputs and current UI labels when readers need them to reproduce a result.

Run `python -I scripts/check-docs.py` to check translation pairs, repository links, and section references. CI runs the same check.

## Code style and implementation

- Use the project’s Rust 2024 edition and the default rustfmt rules. Run `cargo fmt --all`. Clippy checks libraries, binaries, and tests. Indent PowerShell with four spaces and YAML with two.
- `crates/lunima-core` defines the public interfaces. Its `src/kernel/` implements durable execution, permissions, and receipts. `crates/lunima-local` supplies the local protocol, CLI, and demo tools. `apps/desktop` contains the React frontend and the `src-tauri` window host.
- Propagate file, database, and external-input errors through `Result`. Surface an actionable error at the task or CLI boundary. Commit task state and its event in the same transaction. Commit the dispatch record before calling the tool. Reuse the recorded operation ID when retrying.

## Choose a test

Model behavior evaluations run separately from kernel contract tests. Install the candidate wheel in a clean environment and run `python -I sdk/python/evals/run.py --report target/agent-behavior.json`. The report records each case in the fixed dataset and the process exits with a nonzero status on failure. For MCP tests, install the `mcp` extra for the same wheel. Tests use independent service processes or loopback HTTP and require no external account. [Behavior scoring and model adapters](sdk/python/docs/evaluation.md)

Choose the smallest test that catches the regression. Use `cargo test --locked <test_name>` to run a single Rust case during development.

| Behavior | How to verify it |
| --- | --- |
| Pure logic or argument validation | Test the boundary inputs that change the result in the module’s unit tests. |
| Authorization, transactions, retries, and recovery | Exercise the kernel with a temporary workspace, real SQLite, and a controlled host. Check state, events, and the number of actual writes. |
| Client exit, reconnection, and demo output | Start a separate process, reconnect by task ID, and open the persisted file. Each source link should resolve to the original fixture passage. |

The workflow tests cover baseline delivery and Chinese output on Windows PowerShell 5.1. Control tests cover revisions, cancellations, command retries, and late tool receipts. Recovery tests stop a real process after an external write and cover human verification. Routine tests use a deterministic model. Evaluate live model quality with the first-workflow materials. [Workflows](crates/lunima-local/tests/workflow.rs) · [Controls](crates/lunima-local/tests/task_controls.rs) · [Recovery](crates/lunima-local/tests/recovery.rs) · [Acceptance materials](docs/first-workflow.md)

SQLite and PostgreSQL share suites for scheduling, collaboration, one-time follow-ups, goal revisions, memory, and background checks. Run a SQLite suite with `cargo test --locked -p lunima-core --features sqlite --test follow_ups`. For PostgreSQL, set `LUNIMA_TEST_DATABASE_URL` to a **dedicated empty test database** and run the command below. Alternatively, `python scripts/test-postgres.py --bin <postgres-bin-directory>` creates an isolated temporary cluster and exercises the embedded host. [Scheduling](crates/lunima-core/tests/parallel.rs) · [Collaboration](crates/lunima-core/tests/agents.rs) · [Follow-ups](crates/lunima-core/tests/follow_ups.rs) · [Agent runtime](crates/lunima-core/tests/agent_runtime.rs)

```console
cargo test --locked -p lunima-core --no-default-features --features postgres-store --test parallel --test follow_ups --test agents --test agent_runtime -- --ignored
```

## Run the checks

From the repository root, run `./scripts/check.ps1` for formatting, Clippy, and Cargo tests. Each failed check returns an error. The equivalent shell commands are `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked`. GitHub Actions invokes the PowerShell checks on Windows and Ubuntu for pull requests and pushes to `main`. The Windows demo script leaves its draft and events in a temporary workspace for inspection. [Demo script](scripts/demo.ps1)

### Python SDK

The SDK uses a `src` layout and a separate lockfile for its native Rust bridge. With pip 25.1 or newer, install development tools from the repository root, then check lint, formatting, types, and the native bridge.

```console
python -m pip install --group sdk/python/pyproject.toml:dev
ruff check sdk/python
ruff format --check sdk/python
mypy --config-file sdk/python/pyproject.toml sdk/python/src/lunima
cargo clippy --locked --manifest-path sdk/python/native/Cargo.toml --all-targets -- -D warnings
```

Build a source distribution and reconstruct its wheel with `python -m build --outdir target/python-dist sdk/python`. Linux x86_64 CI uses Ubuntu 24.04, `patchelf`, and `MATURIN_PEP517_ARGS="--compatibility manylinux_2_39"` so Maturin checks the glibc floor and handles dynamic libraries. Windows uses a native x64 toolchain. Check metadata with `twine check --strict "target/python-dist/*"`, then install the wheel in its own environment. [Distribution and installation](sdk/python/README.md)

Run `python -I -m unittest discover -s sdk/python/tests -v` against SQLite. Run `python -I scripts/test-host-checkpoint.py -v` to exercise two held tasks, an independent chat reusing the only worker, a host restart with a different model, cancellation, and duplicate release. Use the installed environment’s Python for `scripts/test-postgres.py --bin <postgres-bin-directory> --python-sdk` to run the same contracts and checkpoint test against an isolated PostgreSQL instance.

### Windows desktop and installer

Run `./scripts/check.ps1 -Desktop` for TypeScript checks, the Vite production build, and a real WebView2 window regression. The tests use temporary workspaces and cover IME Enter events, restored chats, model selection, overlapping requests, and cancellation. Frontend dependencies are pinned in `apps/desktop/package-lock.json`. Run `npm ci` once in `apps/desktop/`, then `npm run desktop:dev` for a hot-reloading window or `npm run desktop:package` for a Windows installer.

The model tests start a local HTTP endpoint to inspect model IDs, requests across turns, new-chat isolation, and call counts after a disconnect. QQ and Gmail use test credentials. Native tests cover Windows DPAPI, OAuth callback validation, and MIME generation for a confirmed mail preview. Live account consent, sending via a real phone, and hosted model quality have separate acceptance checks.

For a build with a publisher-provided Google sign-in, register a Google Cloud desktop OAuth client for Lunima and enable the Gmail API. Set `LUNIMA_GOOGLE_OAUTH_CLIENT_FILE` to the JSON file’s absolute path before running `npm --prefix apps/desktop run desktop:package`. The build validates and embeds the desktop client ID and secret. Google treats installed apps as public clients. The flow uses the system browser, PKCE, and a loopback callback. Keep the publisher’s JSON outside source control. Builds without the variable can import a personal client or reuse an existing configuration.

Installer upgrade tests need two releases. Before building the new one, save the old `target/release/nsis/x64` directory and `target/release/lunima-desktop.exe`. Run `./apps/desktop/tests/upgrade.ps1 -PreviousSource <old-NSIS-directory> -PreviousBinary <old-exe>`. The test uses a separate install identity and temporary directory, performs an interactive upgrade, and checks the uninstaller marker, version, original install location, chats, drafts, theme, and connection credentials. Pass `-Screenshots <directory>` to save the installer windows.
