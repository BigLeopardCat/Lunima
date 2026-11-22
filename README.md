# Lunima

Lunima（灵越）是一个开发中的通用异步智能体内核。目标是让你能把一件事交给它，离开后再回来改主意。它应当记得你要的结果、上次做到哪一步，以及什么事需要你亲自决定。

Lunima 这个名字把 *luna*（月）和 *anima*（呼吸、灵魂）放在一起，也把「泠月喵」的月留了下来。我们想赋予 AI 的那点灵气，体现在相处和做事的细节里。昨天已经说好的要求，今天还记得。条件变了，能自己换个做法。答应交付的东西，能拿给你看，也能说明还有什么没有做成。

## 第一版交付什么

已经确定的产品选择是先交付可嵌入的内核，用一个最小客户端验证它。首批用户、桌面或 Web 产品形态留待实际使用后确定。当前原型采用 Rust、本地执行进程、SQLite 和命令行客户端。固定响应的样例可以提交、重连，并在写入前修改目标或取消任务。

| 能力 | 用户应能观察到什么 |
| --- | --- |
| 异步执行 | 接到任务即返回编号。只要执行节点在线，关掉客户端后，已获准的工作仍可推进 |
| 记住委托 | 重连后能看到当前目标、已完成的步骤和最后一个待解决的问题 |
| 并行与自主协调 | 独立任务和同一目标中互不依赖的步骤能同时推进。某项工作等人回复时，其他工作仍可交付 |
| 动态调整 | 新证据或工具失败时，内核能调整子目标、依赖和顺序。用户改优先级后能看见下一步安排及在途动作的去向 |
| 多对话沟通 | 同一项任务能在获准的多个对话中持续，内核能主动去对应对话求证，把回复接回原任务。不同委托各自找到正确的收件方 |
| 变更与取消 | 任务途中可以改要求或撤回。用户能分清新指令何时收到、何时生效，以及此前哪些动作已经发生 |
| 有分寸地行动 | 内核可以在授权范围内调整步骤。遇到新的接收方、新的可访问资源或需要用户取舍的目标冲突时，把决定交还给用户 |
| 可检查的交付 | 重要进展、待决定事项和完成结果可由宿主呈现。结果附可打开的产物或可核对的回执 |

## 内核和宿主各负责什么

内核负责任务执行、目标修订、恢复，以及在调用工具前核对授权。宿主提供用户身份、可用工具、允许访问的资源与交互界面，并在工具执行处落实相应权限。用户可以把一个目标托付给内核，新增权限仍由用户或宿主授予。

在同一项委托里，用户可以问「你为什么这么判断」，得到与原始材料和当时要求对应的回答。任务的工作记录用于这次委托。跨任务复用偏好时，用户需要能看见、纠正和清除这些记录。

首个可用内核有两组验收。先让一项委托经过断线、改口和重启仍能交付，再让两项委托在多个对话里同时工作、自行协调并动态调整。两组都属于首版。跨任务偏好记忆、完整桌面或 Web 客户端和面向第三方的扩展接口，按实际用例推进。

## 在本地开始开发

需要 Rust 1.92 或更新的工具链及 C 编译环境（SQLite 随程序编译，无需单独安装数据库）。首次构建需要下载 Cargo 依赖；之后固定模型演示不访问模型服务。

在 Windows PowerShell 里一键复验：

```powershell
./scripts/demo.ps1
```

脚本编译后在新的系统临时目录启动执行进程。提交客户端退出后，脚本用同一任务编号重新查询，并核对重复提交回执、快照和最后一条事件。成功时终端显示 `Status: completed`、事件数、游标、草稿路径和全文。打开 `Draft` 指向的 Markdown 文件，四条相对链接可跳到本次运行的材料小节。`snapshot.json`、`events.json`、`materials/`、`drafts/` 和数据库都保留在打印的工作目录中。脚本结束时停止执行进程。

手动运行时，在第一个终端执行：

```powershell
cargo build --locked
./target/debug/lunima --workspace .lunima serve
```

在第二个终端提交，记下返回的 `task` 后即可关闭第二个终端。稍后重新打开终端，使用原编号查询：

```powershell
./target/debug/lunima --workspace .lunima submit --command-id compare-001
./target/debug/lunima --workspace .lunima show <task>
./target/debug/lunima --workspace .lunima events <task> --after 0
```

`show` 的 `artifact` 是实际草稿的绝对路径，`cursor` 是与状态快照一致的事件序号。将它传给 `events --after` 可以补取后续事件。重发同一 `command-id` 返回原任务；新的独立委托应换一个编号。关闭客户端不影响执行；关闭执行进程后，需用相同工作目录重新 `serve`。Linux/macOS 使用 `target/debug/lunima`，其余命令相同；当前实际验收宿主为 Windows。

日常开发可以一次运行格式、Clippy 和测试检查。

```powershell
./scripts/check.ps1
```

提交格式、各模块的实现约定、测试分层及对应的 Cargo 命令见[贡献指南](CONTRIBUTING.md)。当前可演示的功能及恢复边界见[原型约定](docs/adr/0002-first-chain.md)。

### 在写入前修改或取消

保持前面的执行进程运行。在仓库根目录用 PowerShell 7 提交一项带暂停点的任务。`show` 返回 `waiting` 时，固定模型已提出含费用的草稿，执行进程正在等客户端放行。此时可以关闭终端，记下任务编号后再连接。

```powershell
$cli = './target/debug/lunima'
$runId = [guid]::NewGuid().ToString()
$task = (& $cli submit --command-id "$runId-submit" --pause-before-write | ConvertFrom-Json).task
& $cli show $task
```

看到 `waiting` 后，在同一任务把目标改为只比较离线能力。修订回执中的 `version` 应为 2。放行后用 `show` 查询到 `completed`，打开 `artifact` 中的路径，能看到甲的离线行为、乙的已知条件和待确认项，以及两条来源。

```powershell
& $cli revise $task --version 1 --command-id "$runId-edit" --goal offline-only
& $cli release $task --version 2 --command-id "$runId-release"
& $cli show $task
```

要验收取消，重新执行第一段创建另一项任务，等它进入 `waiting`，再运行下面的命令。两次回执都显示 `cancelled`，这项任务的草稿数为零。

```powershell
& $cli cancel $task --version 1 --command-id "$runId-stop"
& $cli release $task --version 1 --command-id "$runId-release"
& $cli events $task
```

`--version` 填客户端上次看到的目标版本，`--command-id` 在重试同一指令时复用。暂停点、控制回执及重启后的行为见[写入前控制约定](docs/task-lifecycle.md#本地原型的写入前控制)。下一项验收是在草稿落地与回执入库之间中断执行进程，验证重启后能查回原结果，并在证据不足时显示「结果待核实」。[路线图](docs/roadmap.md#接下来怎样拆小验证)

- [首个任务与验收](docs/first-workflow.md) 给出两份输入、改口前后的预期草稿，以及可重复的故障场景。
- [任务运行约定](docs/task-lifecycle.md) 定义提交回执、目标修订、取消和工具结果在什么时刻生效。
- [并行协调与多对话验收](docs/coordination.md) 给出两项委托、三个对话和可复现的调度、路由、恢复检查。
- [本地执行与存储的技术提案](docs/adr/0001-local-runtime.md) 记录内核、执行进程、宿主的分工，以及何时重新评估单机方案。
