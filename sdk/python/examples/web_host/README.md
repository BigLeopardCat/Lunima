# Embed a domain agent in a Web backend

[简体中文](README.zh-CN.md)

This Starlette host uses the installed Python SDK and a single runtime owner. Choose `equipment` to read the loan policy and submit a loan request, or `editorial` to read the style guide and submit a pitch. Both use the same HTTP handlers and model adapter. The domain definitions, instructions, business tools and operation ledger are in [domains.py](domains.py). [HTTP host](app.py)

## Start

Install the platform wheel into a Python 3.11+ virtual environment at its final path. From the repository root, install the example's HTTP dependencies.

```console
python -m pip install -r sdk/python/examples/web_host/requirements.txt
```

Set the following in the environment of the Web server.

| Variable | Value |
| --- | --- |
| `LUNIMA_MODEL_URL`, `LUNIMA_MODEL`, `LUNIMA_MODEL_KEY` | The chat-completions API prefix, model ID and key belonging to that service. |
| `LUNIMA_WEB_DATA` | A durable directory for the task database and example business ledger. |
| `LUNIMA_READER_TOKEN`, `LUNIMA_OPERATOR_TOKEN` | Two distinct bearer tokens you generate. A reader gets the read tool. An operator also gets the write tool, subject to approval of the exact action. |
| `LUNIMA_DOMAIN` | `equipment` (default) or `editorial`. Use a separate task database when switching deployments. |
| `LUNIMA_WEB_POSTGRES` | Optional DSN for a dedicated PostgreSQL task database. The sample's business ledger stays in SQLite in the data directory. |

```console
python -m uvicorn app:create_app --factory --app-dir sdk/python/examples/web_host --host 127.0.0.1 --port 8080 --workers 1
```

In another terminal with the operator token set, submit a task, save its returned ID, and read its event stream. This example uses a POSIX shell.

```sh
room=$(python -c 'import uuid; print(uuid.uuid4())')
tasks="http://127.0.0.1:8080/rooms/$room/tasks"
auth="Authorization: Bearer $LUNIMA_OPERATOR_TOKEN"
task=$(curl -fsS -H "$auth" -H 'Content-Type: application/json' "$tasks" \
  -d '{"command_id":"read-policy-1","goal":"Read the equipment loan policy."}' \
  | python -c 'import json,sys; print(json.load(sys.stdin)["task"])')
curl -NsS -H "$auth" "$tasks/$task/events"
curl -fsS -H "$auth" "$tasks/$task"
```

The snapshot contains the task version, state, artifact and any `waiting_on` entries. To approve an action, POST `{"request":"<approval ID>","allow":true,"version":1,"command_id":"review-1"}` to the task's `/review` endpoint. Pass the actual version from the snapshot. `/steer` accepts `text`, `version` and `command_id`; `/cancel` accepts just the last two. Answer a pending question via `/reply` with `request`, `text`, `version` and `command_id`. Retry a command with its original ID. To resume the SSE stream, supply the last received sequence in `Last-Event-ID`. SSE carries persisted task events. A client reads the completed answer from `artifact`.

## Adapt it

To reproduce the HTTP checks without a provider account, run `python -I sdk/python/examples/web_host/verify.py --wheel <installed-wheel> --output target/web-host-validation.json` in the same environment. Add `--postgres-bin <PostgreSQL-bin-directory>` to create isolated PostgreSQL clusters alongside the SQLite cases. The report records each domain, storage backend and observed results. The verifier uses a loopback model and temporary bearer tokens.

Replace the example's fixed token-to-principal mapping with the website's authenticated identity and roles. Derive tenant, subject, grants and access to business objects on the server. Keep the same task handle and database across disconnects. The business write stores its stable operation ID in the same transaction as the record. After a restart, the tool reconciles by that ID. When integrating an external service, implement this check against the service's own receipts.

The example grants access to at most four prior turns in the same authenticated conversation within an 8 KiB evidence budget. Its completion policy accepts model-authored prose. If the website promises an external result, require the corresponding business receipt in the completion policy.

The example enables `ChatCompletionsModel(..., allow_clarification=True)`. When a fact or choice is missing, the model can call `lunima_ask_user` with a question. Show the pending question in `input_requests` and submit the reply on that task. After a restart the model receives the original goal, answered questions and authorized tool receipts. Hosts without a reply UI can leave the option at its default of `False`.
