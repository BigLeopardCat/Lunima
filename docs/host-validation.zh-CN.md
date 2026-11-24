# Core 0.4 与 SDK 0.3 宿主验收

[English](host-validation.md) · 简体中文

验收使用安装后的 Python 发行包、Windows 桌面和独立部署的 Linux Web 宿主。每个任务数据库由一个调度器持有。下文的耗时按各场景明确列出的起止阶段计算。

## SDK 0.3.1 模型限流与升级

博客维护者从 `9ff507a` 构建 Linux wheel，在 SQLite 和 PostgreSQL 上独立复验了同一组合成 HTTP 请求。每个库共发出十次请求，五次返回 200，五次返回 429，峰值为两个同时在途。宿主在五秒冷却期间停机。重新启动后，临时限流任务沿用原任务 ID 和目标版本，两库分别在 5.054 秒和 5.416 秒后重试，最终取得一个工具回执。另一项任务在第二次 429 后用尽重试额度，工具调用为零。Windows 调用真实模型的四次请求均返回 200。生产博客使用本地客服执行器，这次 Linux 验收在隔离环境运行。[已验收的运行时源码](https://github.com/BigLeopardCat/Lunima/commit/9ff507a4989ededd89b3e1b11748cb5e6205ea4d) · [分阶段耗时与复验命令](../sdk/python/docs/observability.zh-CN.md#慢模型调用与限流)

SDK 0.3.1 能用原编号恢复 0.2.0 的待审批任务、核对回执丢失的写入。该写入的外部账本仍为一次调用、一条业务记录。用 0.3.0 的 SQLite 升级时，任务编号和三类首次模型回调结果（`returned`、`timeout`、`error`）全部保留。为运行中的 SQLite 任务库制作副本时，用在线备份 API，Python 可调用 `sqlite3.Connection.backup`。维护者复验时发现，只复制主文件会漏掉已提交、仍在 WAL 的记录。Linux 报告包括 `pressure-summary.json`、`recovery-0.2-to-0.3.1.json` 和 `timing-0.3.0-to-0.3.1.json`。[SQLite 在线备份](https://www.sqlite.org/backup.html)

| 已验收的 0.3.1 发行物 | SHA-256 |
| --- | --- |
| `lunima-0.3.1-py3-none-win_amd64.whl` | `e52b22b20e74d568d4abc85fec115b6188533cb134e562613032e0a1154d551e` |
| `lunima-0.3.1-py3-none-manylinux_2_39_x86_64.whl` | `745da4cad3a521b523e59e75c507757f7e3af28513aedd578529b9cf96b1e6c8` |
| `lunima-0.3.1.tar.gz` | `70f457eaa1dabe5feca3980b0d5f1dc2ea842a6080098b6d285eaaea7eba7942` |

## 已验证的契约

| 契约 | 验收结果 |
| --- | --- |
| 结构化工具 | 记录查询工具的回执说明查询覆盖范围，独立的标签写入工具在审批、派发前用 JSON Pointer 指出错误字段。参数修正并获批后执行一次。Rust 注册、Python 回调与 MCP stdio 提供者共用同一参数契约。已派发但回执未知的写入按原操作编号核实。[提供方验收](../sdk/python/tests/test_tool_contract.py) · [MCP 验收](../sdk/python/tests/test_mcp.py) |
| 任务内等待 | 单槽位下第一项任务等待时，第二项完成。强杀进程并错过期限后重启，第一项任务保留原编号、目标版本、计划和观测，到期事件出现一次。SQLite 和 PostgreSQL 上取消、替换目标均撤销旧计时器。[Rust 强杀测试](../crates/lunima-core/tests/follow_ups/task_timer.rs) · [Python 宿主测试](../sdk/python/tests/test_runtime.py) |
| 指标与限额 | 2 个槽、8 个客户端、32 项混合任务下，SQLite 与回环 PostgreSQL 的首次派发 P95 分别为 260 和 459 毫秒，准入至执行器开始的 P95 分别为 252 和 406 毫秒。两库均交付 28 项，按计划取消 4 项，工具回调峰值均为 2。各段单独计算百分位数，负载使用 Windows 调试构建。本轮维持原调度策略。[分段数据和复验命令](../sdk/python/docs/observability.zh-CN.md) |
| 上下文与检索 | 记忆纠错、遗忘与授权隔离在重启后生效。博客客服对六条人工编写的公开问题都没有派发搜索。独立调用线上搜索，原问有 1 条首位命中，人工关键词改写后 6 条均首位命中。在固定的 26 个片段上，全文检索首位命中 5/6，BGE 配合 pgvector 为 4/6，两者前三均为 6/6。样本来自公开文章。[逐题结果与复现](../sdk/python/docs/retrieval.zh-CN.md) |
| 受控主动性 | 桌面真实调用所配置的 `deepseek-v4.1-flash` 处理五个合成场景。它会追问不明确的目的地，对无法按期交付的方案提出替代，在出现匹配的新证据时选择联系，遇到重复证据和已撤销授权时保持静默。另用 Core 与 SDK 实测发布、免打扰、冷却间隔及在途撤回。[主动性评测](../sdk/python/docs/initiative.zh-CN.md) |

## 安装、升级与恢复

Windows 0.3.0 发行 wheel 使用 Python 3.12.11、MCP 2.3.0。SQLite 与 PostgreSQL 17.12 各通过 53 项 SDK 测试，零跳过，包含 8 项 MCP 客户端及服务端测试，两库还各通过一项单独执行的宿主检查点恢复测试。检索对照使用独立数据库和 pgvector 0.8.7，另一个 PostgreSQL 库在未安装向量扩展时验证全文检索。以下命令在仓库根目录、安装对应 wheel 和可选依赖后运行。检索指南说明了对照所需的两个临时数据库。[SDK 安装](../sdk/python/README.zh-CN.md) · [检索测试环境](../sdk/python/docs/retrieval.zh-CN.md)

```console
python -I -m unittest discover -s sdk/python/tests -v
python -I scripts/test-host-checkpoint.py -v
python -I scripts/test-postgres.py --bin <postgres-bin-directory> --python-sdk
```

Windows 在旧执行器运行时从独立安装的桌面 0.6.2 原位升级到 0.6.3。活动任务沿用原问题编号继续，待审批动作在确认前派发零次、确认后一次。模拟计费服务已经写入但丢失 HTTP 回执，升级后重新查验，任务保留原操作编号并等待进一步核实，服务方账本只有一笔。旧卸载器调用零次，对话、主题、模型及接入设置均保留。测试使用独立安装标识和最终发行的 EXE。[桌面用例与复验命令](../sdk/python/docs/initiative.zh-CN.md)

博客维护者用 SDK 0.2.0 留下一份合成的 SQLite，保留读取中断、写入待审批、外部已写入但应答丢失三种状态，独立 PostgreSQL 16 记录外部调用与业务写入次数。在数据副本上用安装后的 Linux 0.3.0 wheel 接管，三个原提交编号均返回原任务。中断的读取完成，原审批编号可批准一次，未决写入按原操作编号找回外部回执，两类写操作各只有一次实际尝试、一条业务记录。过期版本及跨账号读取、审批均被拒绝。博客端也验证了查询参数纠错后真正检出公开文章 129，单槽位下任务内等待和跨停机到期恢复，以及按身份隔离的运行时间线。[联调候选](https://github.com/BigLeopardCat/Lunima/commit/8ad2d6babf913bff15f8f0e73d8dd119450b3ba4) · [博客宿主代码](https://github.com/BigLeopardCat/Saudade-Blog/blob/ec2fdffabbf7494a5b72993270db47f205de7bc0/tools/support-worker/agent_worker.py)

博客维护者用最终运行时提交 `2423a8e` 重跑了旧版升级和公开搜索契约，又用最终 wheel 打开了由前一个 0.3 候选真实创建的 SQLite 和 PostgreSQL 16 任务库。旧任务编号、计时记录均保留。旧记录未知的执行器开始时间为空，新任务则按执行器开始、进入模型、首派发的实际顺序记录时间。服务器按完整运行时提交编号保存 Linux wheel 及四份报告，文件名为 `migration-old-command-result.json`、`web-contract-result.json`、`sqlite-timing-result.json` 和 `pg-timing-result.json`。

部署时在最终发布目录创建虚拟环境、就地安装 wheel，再将服务指向该解释器。任务库和外部回执账本沿用持久化路径。博客端实测复制已安装的环境后，原生启动脚本仍引用旧解释器的绝对路径，造成服务启动失败。[部署说明](../sdk/python/README.zh-CN.md#安装)

## 已验收的发行物

SDK 0.3.0 运行时源码固定为 `2423a8e`。桌面另含 `857eb16`，处理窗口和执行器同时首次写入诊断库时的竞争。连续 20 次冷启动均保留两个进程的全部 40 条日志，以及写入恢复后的第 41 条记录。桌面升级使用下表中的安装包和可执行程序。Windows wheel 和源码包均通过严格的包元数据检查。在独立环境中从源码包重新构建 wheel，三项提供方契约用例和宿主检查点重启用例全部通过。[运行时源码](https://github.com/BigLeopardCat/Lunima/commit/2423a8e602801f27b46bf1add48875f51352bbf8) · [桌面日志并发测试](../crates/lunima-local/src/diagnostics/tests.rs)

| 发行物 | 本次构建的 SHA-256 |
| --- | --- |
| `Lunima_0.6.3_x64-setup.exe` | `7ca8e6d607cf393fde66d8f504d8939089f1ea056d140d2edc411d783064e198` |
| 安装后的 Windows 可执行程序 | `fce474f944e0a3aabe886cc5f8ba3016a0b74e38ad877ea9b62d5fff1c573344` |
| `lunima-0.3.0-py3-none-win_amd64.whl` | `910d945d172dedc3e3f7927fba034f7d819918a8ff68b3495088c5bdda6d718e` |
| 博客端 `lunima-0.3.0-py3-none-manylinux_2_39_x86_64.whl` | `a531f210a561a4f39e7c9c7f7ac26cbcb3833f2a1d9ac7c9c0c7bb53cd742fa2` |
| `lunima-0.3.0.tar.gz` | `0fc7870b95bd52a5a6da337fa0c092236dc61caab5b67e13c4faa7d022cbd381` |

## 线上博客原有基线

博客维护者使用合成账号、实际 HTTP 后端、SQLite 任务库和博客自身的 PostgreSQL 工单库测量了已部署的 0.2.0。8 个执行槽、64 客户端提交 160 条咨询，17.87 秒全部完成，实测同时在途的工具峰值为 8，答案 P95 为 12.46 秒。另一次按每秒 5 条持续提交 300 条，无重复回复，答案 P95 为 2.13 秒。强杀宿主和原生子进程后恢复 13 条只读咨询。本轮升级在独立环境验证，生产博客仍运行 0.2.0。[博客实现](https://github.com/BigLeopardCat/Saudade-Blog/commit/ec2fdffabbf7494a5b72993270db47f205de7bc0) · [下一轮验证](roadmap.zh-CN.md#下一轮验证)
