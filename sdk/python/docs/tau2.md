# Evaluate airline support with τ²-bench

English · [简体中文](tau2.zh-CN.md)

The paired evaluation runs all 50 tasks in the official τ²-bench v0.2.0 Airline text domain twice per arm, for 200 planned simulations. It compares the upstream `llm_agent` with Lunima using the same models, tools, simulator, seeds, and official `ALL` scorer. Each Lunima simulation runs in its own SQLite workspace and records tool receipts. [Pinned benchmark and scorer](https://github.com/sierra-research/tau2-bench/tree/f8de30c298689cbe0117d76a378e7315a17e5bd8)

## Set up and verify offline

From the repository root in PowerShell, use Python 3.12, `uv`, and a locally built Lunima SDK wheel.

```powershell
$tau = 'target/tau2-bench'
New-Item -ItemType Directory -Force $tau | Out-Null
curl.exe --fail --location --output "$tau/upstream.zip" https://codeload.github.com/sierra-research/tau2-bench/zip/f8de30c298689cbe0117d76a378e7315a17e5bd8
python -X utf8 -I sdk/python/evals/tau2_lunima/prepare.py "$tau/upstream.zip"
uv venv --python 3.12 "$tau/venv"
$tauPython = "$tau/venv/Scripts/python.exe"
uv pip install --python $tauPython --only-binary :all: --no-deps -r "$tau/locked-deps.txt"
uv pip install --python $tauPython --no-deps -e "$tau/upstream" '<Lunima-wheel-path>'
uv pip check --python $tauPython
& $tauPython -X utf8 -I sdk/python/evals/tau2_lunima/run.py --smoke
```

The smoke test runs one scripted simulation per arm with no provider calls. Open `target/tau2-bench/smoke/summary.json` for coverage and the native tool receipt count.

## Run with an authorized provider

For a local OpenAI-compatible broker, set `OPENAI_API_KEY` to its temporary credential and `OPENAI_API_BASE` to its loopback address ending in `/v1`. Then run the evaluation.

```powershell
& $tauPython -X utf8 -I sdk/python/evals/tau2_lunima/run.py --out "$tau/hosted" --model openai/deepseek-v4.1-flash --concurrency 4
```

To use the configured OpenCode Go DeepSeek Flash profile on Windows, run the desktop launcher from a Visual Studio Developer PowerShell.

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path $tau) 'hosted'
cargo test --locked -p lunima-desktop configured_desktop_tau2_airline -- --ignored
```

The desktop launcher forwards the shell environment to the broker. Use the same output path and dependencies when continuing a run.

| Operation | Setting and effect |
| --- | --- |
| Default handling of a short 429 | An explicit rate-limit code and a positive `Retry-After` of at most 60 seconds allow one cooldown per ledger. Active simulations settle before the runner admits unclaimed positions. |
| Stop at the first 429 | Set `LUNIMA_TAU2_FAIL_FAST=1`, or use `--fail-fast` with `run.py`. |
| Probe a saved unknown 429 | With explicit authorization, set `LUNIMA_TAU2_PROBE_429=1` and launch again. All three OpenCode usage windows must be healthy. The runner starts one unclaimed simulation at concurrency one and leaves the stop in place. A new 429 ends the probe. |
| Continue after a scored probe | In a separate launch with explicit authorization, unset the probe flag and set `LUNIMA_TAU2_RESUME_AFTER_CANARY=1`. The scored probe must match the active stop exactly, and the usage preflight must pass again. The run continues only the original plan's unclaimed positions. |
| Continue after broker unavailability | After fixing the broker, use `--resume-broker` with `run.py` or set `LUNIMA_TAU2_RESUME_BROKER=1` for the desktop broker. This applies to saved broker-unavailable HTTP 503 stops. |
| Regenerate reports | Run `run.py --out "$tau/hosted" --report-only` with the original model and dependencies. |

Hard quota, an unclassified 429, or a second short 429 leaves the run paused. Provider responses already in flight still contribute status and billing evidence. Model requests and previously claimed simulations are never replayed. A usage-window reset time describes the meter. The report only supplies a cooldown deadline when the response provides the required evidence. [OpenCode Go usage interface](https://opencode.ai/docs/console/go/)

## Read the results

- `summary.json` records plan coverage, matched results, stop evidence, cooldowns, and the latest 429 probe.
- `upstream-results.json` and `lunima-results.json` hold scored transcripts in the official format.
- `ledger.sqlite` records every claimed simulation. `runtime/*.sqlite` holds native tasks and tool receipts.
- `provider.jsonl` records usage, validated reset times, HTTP status, latency, and available billing fields. Quota consumption and actual charges are reported separately.

Full-domain pass¹ and pass² require scores for the entire arm. The matched repeat metric only includes tasks with both trials scored in both arms and reports its denominator.

### November 25 airline run

The original 200-position plan used SDK 0.3.2 and DeepSeek V4.1 Flash for both arms. All positions were claimed once, 177 were scored. The remaining 23 comprise 12 failed simulations, 6 process interruptions and 5 provider stops. The runner retained these records and returned an incomplete-score exit status. The unknown-429 probe was scored successfully.

Across the 87 same-task, same-seed pairs with both scores, both passed 50, both failed 30, only Lunima passed 3, and only the reference passed 4. On the 38 tasks with both trials scored for both arms, estimated single-trial success was 61.8% for each. Lunima passed both trials for 20/38 and the reference for 22/38. The full-domain two-trial result is unavailable. Local artifacts are under `target/tau2-bench/hosted/`.

### Replay tool discovery offline

Use the virtual environment above, the cached official Airline tool definitions, and the two scored transcript files. The replay queries the current SDK's lexical catalog with the first nonempty simulated user utterance from each reward-one simulation, then expands the top result. It matches assistant call IDs to recorded tool responses to identify the first executed tool. Everything runs locally using the saved benchmark traces.

```powershell
$previousPythonPath = $env:PYTHONPATH
try {
    $env:PYTHONPATH = (Resolve-Path 'sdk/python/src').Path
    & $tauPython -X utf8 -B sdk/python/evals/tau2_lunima/catalog_replay.py --upstream-root "$tau/upstream" --upstream-archive "$tau/upstream.zip" --results-dir "$tau/hosted" --output target/tool-discovery-comparison/comparison.json
} finally {
    $env:PYTHONPATH = $previousPythonPath
}
```

The eager OpenAI schema for 14 tools occupies 10,365 bytes of compact UTF-8 JSON. Keeping all 14 names available takes 322 bytes. Across 109 simulations, up to five summaries plus one expanded result averaged 1,463.19 bytes and had a median of 1,221 bytes. The average was 85.88% smaller than the full schema. The recorded first tool appeared in the top five for 34/109 simulations, including 18/56 upstream and 16/53 Lunima. That proportion measures agreement with recorded behavior. The report records denominators, candidate IDs, and payload byte distributions for each arm. [Offline replay script](../evals/tau2_lunima/catalog_replay.py)
