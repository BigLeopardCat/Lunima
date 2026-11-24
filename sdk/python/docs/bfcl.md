# Public function-calling evaluation

English · [简体中文](bfcl.zh-CN.md)

This optional check uses six original public items from the Berkeley Function-Calling Leaderboard (BFCL). The sample IDs are fixed. `multiple_1`, `multiple_2`, `multiple_5`, and `multiple_8` require choosing a tool and supplying its arguments. `irrelevance_12` and `irrelevance_15` test when the available tool should be left unused. The runner reads the original prompts, tool definitions, and answer labels from the published wheel and verifies its SHA-256. [BFCL 2026.3.23 release and provenance](https://pypi.org/project/bfcl-eval/2026.3.23/) · [Berkeley source revision](https://github.com/ShishirPatil/gorilla/tree/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/bfcl_eval/data) · [Berkeley dataset license, Apache 2.0](https://huggingface.co/datasets/gorilla-llm/Berkeley-Function-Calling-Leaderboard)

Both modes use the same single-turn BFCL scorer from Inspect Evals 0.30.0. Inspect Evals maintains its own port of Berkeley's scorer. It grades the proposed function name and arguments or the absence of a call. [Inspect Evals BFCL source and methodology](https://github.com/UKGovernmentBEIS/inspect_evals/tree/cb6b9341bfbd057446722ecf307e433320530d12/src/inspect_evals/bfcl) · [Inspect Evals 0.30.0, MIT](https://pypi.org/project/inspect-evals/0.30.0/) · [Inspect AI 0.3.292, MIT](https://pypi.org/project/inspect-ai/0.3.292/)

## Run the check

Use Python 3.12 with the Lunima candidate wheel installed in an isolated environment. From the repository root, install the optional evaluator and download the benchmark wheel as data.

```console
python -m pip install "inspect-ai==0.3.292" "inspect-evals[bfcl]==0.30.0"
python -m pip download --only-binary=:all: --no-deps "bfcl-eval==2026.3.23" --dest target/bfcl-wheel
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl --provider-only
```

The default run submits one task per case to the Python SDK and Rust runtime with a temporary SQLite database. It builds the provider tool list from the grant-scoped definitions delivered by the SDK callback. The kernel validates the arguments, calls the inert tool, and persists its observation. Each inert tool records its operation and returns a fixed receipt. In `--provider-only` mode the standard Inspect BFCL solver asks for one proposal and records it without tool execution.

The commands above use prewritten model output. On Windows with Python 3.12 and SDK 0.3.2, both modes scored 5 of 6. The runtime dispatched and recorded all four requested calls and made zero calls on the two abstention cases. Inspect Evals 0.30.0 rejected the scalar values of the nested `budget` argument in `multiple_8`. Berkeley's published dictionary checker accepted those same values. The smoke check expects that score difference and keeps the original case. [Berkeley AST checker](https://github.com/ShishirPatil/gorilla/blob/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/bfcl_eval/eval_checker/ast_eval/ast_checker.py)

The `target/bfcl-inspect/` directory contains Inspect `.eval` logs with per-case scores and, for the runtime path, the native task ID, the dispatched operation IDs and `dispatch_matches_proposal`. Read the proposal score with the dispatch result when comparing runs. The six-case result is specific to this slice of single-turn calls.

For a hosted run, append `--model provider/model-id` and use a model with native function calling and credentials already configured for Inspect. Repeat with `--provider-only` for a comparison on the same model. Each mode requests at most one response per case, with model retries disabled. Only the public prompts and tool metadata go to the model. Tool handlers have no filesystem, shell, network or account capability. [Inspect model configuration](https://inspect.aisi.org.uk/models.html)

An authorized host can also supply its own captured tool calls. Append `--export-requests target/bfcl-requests.json` to write each public case ID, messages, and function definitions without the answer labels. Pass the resulting assistant messages back with `--responses target/bfcl-responses.json`. The response file is a JSON array with one record per case. Each record has the original `id` and the provider's OpenAI-compatible `message` object. The runner records the response file hash in both replay logs.

On Windows, the ignored desktop test accepts the exact frozen request file and uses a model profile already authorized for the six public requests. Run from a Visual Studio developer shell. The request file contains the public inputs, and the response file contains the provider's replies and HTTP statuses. The desktop vault supplies the credential inside the native test. [Desktop capture helper](../../../apps/desktop/src-tauri/src/integrations/models/bfcl_eval.rs)

```powershell
$bfclWheel = 'target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl'
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel $bfclWheel --export-requests target/bfcl-requests.json
$env:LUNIMA_EVAL_BFCL_REQUESTS = (Resolve-Path 'target/bfcl-requests.json').Path
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = '<authorized-model-id>'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path target).Path 'bfcl-responses.json'
cargo test --locked -p lunima-desktop configured_desktop_model_bfcl -- --ignored
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel $bfclWheel --responses target/bfcl-responses.json
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel $bfclWheel --responses target/bfcl-responses.json --provider-only
```

On November 24, 2026, the Windows desktop helper used OpenCode Go's `deepseek-v4.1-flash` for one batch. All six requests returned HTTP 200 in 72.35 seconds total. The model selected the expected tool in all four tool-use cases and abstained in both irrelevance cases. Both replays scored 5 of 6 with the same `multiple_8` budget comparison described above. The Lunima replay dispatched and persisted four calls with four distinct operation IDs. Both abstentions produced no dispatch. The response capture and replay logs preserve the per-case results.
