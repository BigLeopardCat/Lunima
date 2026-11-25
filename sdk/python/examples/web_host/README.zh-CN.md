# 在 Web 后端嵌入领域 Agent

[English](README.md) · 简体中文

这个 Starlette 宿主使用已安装的 SDK，每个任务库由一个运行时持有。选择 `equipment` 可以查设备借用规定、提交借用申请，选择 `editorial` 可以查编辑指南、登记选题。两个领域共用 HTTP 入口和模型适配器。领域配置、指令、工具及业务写入回执都在 [domains.py](domains.py)。[Web 入口](app.py)

## 启动

在最终安装位置创建 Python 3.11+ 虚拟环境，安装当前平台的 Lunima wheel。从仓库根目录安装示例的 HTTP 依赖。

```console
python -m pip install -r sdk/python/examples/web_host/requirements.txt
```

在启动服务的环境里设置以下变量。

| 变量 | 用途 |
| --- | --- |
| `LUNIMA_MODEL_URL`、`LUNIMA_MODEL`、`LUNIMA_MODEL_KEY` | 支持 Chat Completions 的服务地址前缀、模型标识及该服务自己的密钥。 |
| `LUNIMA_WEB_DATA` | 保存任务库和业务回执流水的持久目录。 |
| `LUNIMA_READER_TOKEN`、`LUNIMA_OPERATOR_TOKEN` | 自行生成两个不同的令牌。读者只获准读取，操作员可提交写请求，每次写入需批准具体动作。 |
| `LUNIMA_DOMAIN` | 默认 `equipment`，也可选 `editorial`。部署另一个领域时使用独立任务库。 |
| `LUNIMA_WEB_POSTGRES` | 可选，指向专用的 PostgreSQL 任务库。示例业务流水仍使用数据目录里的 SQLite。 |

```console
python -m uvicorn app:create_app --factory --app-dir sdk/python/examples/web_host --host 127.0.0.1 --port 8080 --workers 1
```

另开一个已设置操作员令牌的 PowerShell 终端。提交任务后可观察事件，再读取最终答复。

```powershell
$room = [guid]::NewGuid()
$tasks = "http://127.0.0.1:8080/rooms/$room/tasks"
$headers = @{ Authorization = "Bearer $env:LUNIMA_OPERATOR_TOKEN" }
$payload = @{ command_id = 'read-policy-1'; goal = '查一下设备借用规定。' } | ConvertTo-Json
$task = Invoke-RestMethod $tasks -Method Post -Headers $headers -ContentType 'application/json; charset=utf-8' -Body ([Text.Encoding]::UTF8.GetBytes($payload))
$url = "$tasks/$($task.task)"
curl.exe -NsS -H "Authorization: Bearer $env:LUNIMA_OPERATOR_TOKEN" "$url/events"
Invoke-RestMethod $url -Headers $headers
```

快照中的 `version`、`state`、`artifact`、`waiting_on` 分别表示目标版本、状态、最终答复与等待原因。审批时将 `{"request":"审批编号","allow":true,"version":1,"command_id":"review-1"}` POST 到任务的 `/review`，版本使用实际快照值。向 `/steer` 提交 `text`、`version`、`command_id` 可补充目标；向 `/cancel` 提交后两项可取消任务。向 `/reply` 提交 `request`、`text`、`version`、`command_id` 可回答等待中的问题。重试使用原命令编号。重新订阅 SSE 时，通过 `Last-Event-ID` 请求头传入最后读到的序号。SSE 传递已持久化的任务事件，完成后从快照读取答复。

## 接到自己的网站

在同一虚拟环境运行 `python -I sdk/python/examples/web_host/verify.py --wheel <已安装的wheel路径> --output target/web-host-validation.json`，可以用回环模型和临时令牌复验真实 HTTP 接口。加上 `--postgres-bin <PostgreSQL的bin目录>` 可创建隔离 PostgreSQL 实例，与 SQLite 同测。报告按领域和存储列出结果。

把示例的两个令牌换成网站自己的登录态和角色。由服务端根据可信身份计算租户、用户、资源授权和业务对象访问权。浏览器断开后保留原任务编号和数据库。示例的写入与稳定操作编号在同一事务提交，重启后可按编号核对实际业务记录。接入外部服务时，工具要能根据对方的记录查实执行结果。

示例只授权使用同一身份、同一会话的最近四轮历史，证据预算为 8 KiB。示例接受模型生成的文字作为聊天答复。如果网站承诺已经完成某项业务操作，应在完成判据中核验对应业务回执。

示例启用了 `ChatCompletionsModel(..., allow_clarification=True)`。缺少事实或需要用户取舍时，模型可以调用 `lunima_ask_user` 提问。页面显示 `input_requests` 里的待答问题，再向原任务的 `/reply` 提交答复。重启后，模型能看到原目标、已回答的问题和获准工具的回执。没有回复入口的宿主可保留默认值 `False`。
