# 带来源的上下文与文档检索

[English](retrieval.md) · 简体中文

Python 宿主可以向 `Runtime` 传入 `ContextPolicy`，在每次调用模型前组装上下文证据。模型从 `task["context_items"]` 取得证据。每项都有类型、来源、来源内位置、修订号和正文。宿主决定任务可以读取哪些集合、记忆主题和对话。使用 SQLite 存储任务的宿主也可以使用独立的 PostgreSQL 文档库，或接入自己的检索器。

| 任务授权 | 证据及范围 |
| --- | --- |
| `Grant("memory.recall", topic)` | 当前租户、用户和智能体在指定主题下的最新 Core 记忆，包含来源任务与对话。 |
| `Grant.memory_topic(topic, scope="conversation")` | 当前租户、用户、智能体及当前对话中保存的指定主题。 |
| `Grant("context.retrieve", collection)` | 检索器从当前租户、用户、智能体和指定集合返回的文档片段。 |
| `Grant("context.history", ctx.conversation)` | 当前对话以前可见的目标和交付内容，附任务编号和目标版本。当前轮次不会重复进入证据。 |

```python
from lunima import ContextPolicy, Grant, Runtime
from lunima.retrieval import PostgresPassages

index = PostgresPassages(document_database_url)
index.initialize()
policy = ContextPolicy(retriever=index.lexical, max_bytes=8192, max_passages=5, history_turns=2)
async with Runtime(
    sqlite=task_database_path, model=model, tools=tools, context_policy=policy
) as rt:
    task = await rt.submit(ctx, question, grants=[Grant("context.retrieve", "manual")])
```

检索器可以是同步或异步函数。它收到的 `RetrievalRequest` 包含经过宿主认证的上下文、已授权集合、当前目标和片段数量上限。检索器应在排序前用 `CollectionScope` 的四个字段缩小查询范围。SDK 会复核返回片段的范围。组装提示词时，宿主应将片段正文作为其来源提供的证据。没有集合授权的任务不会调用检索器。

组装顺序为记忆、排序后的文档片段、最近对话。字节预算覆盖紧凑 UTF-8 JSON 证据数组，包括元数据和分隔符。超出剩余预算的条目会整项跳过。宿主另行计算模型供应商对指令、工具、任务状态和证据的 token 上限。开启上下文策略后，每次模型回调使用预算内的记忆，宿主仍可读取原始持久化任务快照。

## 纠错与遗忘

用户说「只在这场对话记住」时，宿主写入 `scope="conversation"`，读取、更新、遗忘和授权时都选择同一范围。用户明确要求在后续对话使用某项偏好时，宿主可写入 `scope="subject"`，并在需要使用该主题的任务上授予 `Grant.memory_topic(topic)`。相同的主题和键在两个范围内可以同时存在，分别维护修订号和命令回执。对话编号取自宿主已认证的 `ctx`。每项事实都保留来源任务、来源对话和当前修订。

```python
await rt.change_memory(
    ctx,
    scope="conversation",
    source_task=source.id,
    topic="writing",
    key="tone",
    value="这份稿件使用正式语气",
    expected_revision=0,
    command_id="confirm-tone",
)
task = await rt.submit(
    ctx, "修改这份稿件", grants=[Grant.memory_topic("writing", scope="conversation")]
)
entries = await rt.memories(ctx, "writing", scope="conversation")
```

从旧版数据库升级后，已有的显式偏好继续归入 `subject`，原调用可按原命令 ID 重放。新建对话时，宿主可以只授予会话范围内的主题。跨对话授权只会提供用户保存的事实及出处。

用 `Runtime.change_memory(ctx, source_task=..., topic=..., key=..., expected_revision=..., value=...)` 纠正已确认的记忆。将 `value` 设为 `None` 即可遗忘。下一次模型决策会从 Core 读取当前修订。文档索引只接收宿主显式写入的文档。遗忘后 Core 保留修订标记，阻止迟到的旧写入恢复该记忆。历史对话单独授权，保留周期由宿主控制。已提交给模型的请求使用提交时的快照。

文档更新使用更高修订号整份替换。来源内位置可以使用 Markdown 小节、页码、单元格区域或字符范围。

```python
from lunima import CollectionScope

scope = CollectionScope.for_context(ctx, "manual")
index.replace(scope, "manual.md", 1, {"§3": "请求在五天后过期。"})
index.replace(scope, "manual.md", 2, {"§3": "请求在七天后过期。"})
index.replace(scope, "manual.md", 3, {})
```

每次替换都会在同一事务中更新正文及关联向量。相同修订和内容可以幂等重试。冲突内容或旧修订会触发 `Conflict`。遗忘会删除索引中的片段与向量，只保留该来源的最近修订号和内容摘要。数据库备份遵循宿主的保留策略。

## PostgreSQL 配置

使用 `PostgresPassages` 需安装 SDK 的 `retrieval-postgres` 扩展依赖。全文查询使用 PostgreSQL GIN 索引、Unicode 词元、汉字相邻二元组及 `ts_rank_cd` 排序。若需余弦向量查询，在文档库中执行 `CREATE EXTENSION vector`，构造索引时传入批量编码器及包含版本的 `encoder_id`，并选用 `index.vector`。编码器接收一组文本和关键字参数 `query`，按输入顺序返回对应的向量。查询只比较相同编码器标识的向量。可使用原来源修订重新调用 `replace` 补建新编码器的向量。此实现对授权范围内的向量执行精确距离计算。[PostgreSQL 全文检索](https://www.postgresql.org/docs/current/textsearch.html) · [pgvector 查询](https://github.com/pgvector/pgvector#querying)

## 公开检索复验

博客宿主用六条运维人员编写的公开问题，实际复验了已部署的客服路由与站内搜索接口。原问在客服中 **0/6** 派发。直接调用公开搜索时，原问 **1/6** 找到首位目标文章，人工关键词 **6/6** 命中首位。第 129 篇的原问在公开搜索本已排第一，客服漏在派发阶段。[问题与标签](../evals/retrieval_cases.json) · [公开文章 129](https://saudade.site/article/129)

本地实验将六篇目标文章的完整 Markdown 写入 PostgreSQL 17.12 与 pgvector 0.8.7。两种方法对同样的 26 个片段查询同样的原问。每个片段都包含文章标题及最长 400 字符的正文窗口，相邻窗口重叠 80 字符。按每篇文章最佳片段的位置去重并计算名次。向量检索使用公开的中文 BGE small v1.5，在 CPU 上运行量化 ONNX，以归一化 CLS 向量和检索查询前缀编码。[模型说明](https://huggingface.co/BAAI/bge-small-zh-v1.5) · [固定 ONNX 发行版本](https://huggingface.co/Xenova/bge-small-zh-v1.5/tree/75c43b069aac4d136ba6bc1122f995fedcfd2781)

| 目标文章 | 真实站内 API 原问首页名次 | 本地全文名次 | 本地向量名次 |
| --- | ---: | ---: | ---: |
| 127 | 未命中 | 1 | 1 |
| 128 | 未命中 | 1 | 2 |
| 129 | 1 | 2 | 2 |
| 130 | 未命中 | 1 | 1 |
| 131 | 未命中 | 1 | 1 |
| 132 | 未命中 | 1 | 1 |

两种方法在六个问题上均将目标排入前三。全文首位命中 **5/6**，MRR 为 0.9167。向量首位命中 **4/6**，MRR 为 0.8333。这项对照只使用六篇主题相关的公开文章，站内实际候选范围和排序不同。这些人工复现问题可作回归样本。生产选型还需要更多候选文档和独立标注的问题。

在仓库根目录复验时，先将当前平台 wheel 和评测依赖安装到最终使用的虚拟环境。把 `LUNIMA_RETRIEVAL_TEST_URL` 设为已启用 pgvector 的临时测试数据库。下列 PowerShell 命令将固定的公开模型和语料保存在 `target`。

```powershell
python -m pip install "psycopg[binary]>=3.2,<4" onnxruntime==1.23.2 tokenizers==0.21.4 numpy==2.2.6
$revision = "75c43b069aac4d136ba6bc1122f995fedcfd2781"
$files = "https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/$revision"
New-Item -ItemType Directory -Force target | Out-Null
curl.exe -fLsS "$files/onnx/model_quantized.onnx" -o target/retrieval-bge-zh-quantized.onnx
curl.exe -fLsS "$files/tokenizer.json" -o target/retrieval-bge-zh-tokenizer.json
python sdk/python/evals/retrieval.py --onnx target/retrieval-bge-zh-quantized.onnx --tokenizer target/retrieval-bge-zh-tokenizer.json --cache target/retrieval-public-corpus.json --report target/retrieval-acceptance.json
python -m unittest discover -s sdk/python/tests -p test_retrieval.py -v
```

报告记录两种名次、客服派发基线、软件版本、模型和语料摘要。保留公开语料缓存即可离线复验。若文章内容变化，需显式使用 `--allow-corpus-change` 才会对新摘要生成报告。任务记忆用例默认使用 SQLite，指定 `LUNIMA_TEST_DATABASE_URL` 则会使用 PostgreSQL。若要单独验证全文索引，将 `LUNIMA_FTS_TEST_URL` 指向另一个没有安装 vector 扩展的临时 PostgreSQL 数据库。

证据评测可用保存的快照另行复验八道外部留出题，记录片段排序、上下文纳入、答案依据和拒答，并附有已部署客服 worker 的独立基线。[评测结果与复现命令](evidence.zh-CN.md)
