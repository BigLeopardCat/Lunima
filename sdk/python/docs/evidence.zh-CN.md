# 带来源的证据与记忆评测

[English](evidence.md) · 简体中文

本地复验使用已安装的 Lunima wheel，分别在 SQLite 和 PostgreSQL 上提交真实任务。两种任务存储查询同一个 PostgreSQL 文档索引。参考宿主授予指定集合的访问权限，执行 PostgreSQL 全文检索或 BGE 余弦向量检索，记录 Python 回调实际收到的上下文。两种检索方法都使用原问及固定规则改写的关键词。确定性答题器从送入上下文的证据中摘录一个句子或一行，或返回无法作答。[SDK 检索契约](retrieval.zh-CN.md) · [复验入口](../evals/evidence.py)

## 冻结的主评测题

主语料有 75 条中文证据笔记，依据六篇 Saudade Blog 公开文章与十二页 Python 3.13 标准库参考文档编写。41 道编写题分为 20 道开发题和 21 道留出题，每组有四题在语料中缺少充分依据。同一组近义题只出现在一个集合。两个 Agent 在看到排名或答案前独立标注，对全部 41 道题能否回答的判断一致，对其中 40 道题给出了完全相同的证据位置集合。`b08` 的额外可接受位置在回放前冻结。规范化后的主评测文件 SHA-256 为 `ae984b5d5d469b305cd6b96b88bee322a00680d79c2bc101cfc9ac247e3ef3ae`。问题和笔记均为公开测试材料，标注由 Agent 完成。[主语料、标签与出处](../evals/evidence_cases.json)

评测环境为 Windows、Python 3.12.11、Lunima 0.3.1、PostgreSQL 17.12 和 pgvector 0.8.7。证据预算为 1,024 字节，每次查询最多返回五段候选。两种任务存储在 21 道主留出题上取得相同计数。

| 检索方式 | 充分依据进入前三 | 充分依据进入上下文 | 有充分依据的答案 | 有充分依据的引用 | 正确拒答 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 全文，原问 | 16/17 | 16/17 | 4/17 | 4/5 | 4/4 |
| 全文，改写 | 16/17 | 16/17 | 4/17 | 4/5 | 4/4 |
| 向量，原问 | 16/17 | 16/17 | 4/17 | 4/5 | 4/4 |
| 向量，改写 | 15/17 | 15/17 | 4/17 | 4/5 | 4/4 |

前三命中、上下文与答案以可回答题数为分母。引用准确率以实际提供的引用数为分母，正确拒答率以无充分依据的题数为分母。有效引用须逐字摘录实际送入上下文的证据，匹配来源、位置和修订，且覆盖同一个充分证据段的全部标注事实。全文检索原问的 16 道题拿到了充分上下文，仍有 12 道缺少充分答案。逐任务记录可查看派发、排序、上下文纳入、回答和引用各环节的首次失败。合成对照也验证了缺少授权时检索调用为零，检索器返回其他账号的片段时模型看不到该证据。

## 博客外部留出题

独立运行的 Saudade Blog 宿主在回放前编写并冻结八道问题。六题在原文中有充分依据，两题所问的具体值在六篇文章中均未说明。其中一些题与主评测涉及同一事实。外部回放以六篇原始 Markdown 的完整 `##` 小节及开头导语构成 21 段。程序按冻结快照校验各篇标题和正文，并验证标注事实确实落在原文行范围内。主评测笔记可支持 H03 与 H04，但遗漏了 H01、H02、H05 与 H06 所需的部分依据。两个语料都缺少 H07 与 H08 所问的事实。笔记覆盖缺口不计入外部回放的排序、上下文或回答失败。[外部标签、摘要与宿主记录出处](../evals/evidence_blog_blind.json)

博客宿主使用已部署的客服 worker、SDK 0.2.0 和临时 SQLite，观察到八题的搜索派发为 **0/8**。H03 被误答为如何到归档或顶部搜索找文章，其余七题均转人工。以加引号的完整文章标题为阳性对照时，实际发起搜索并返回文章 ID `[129, 127, 131, 128, 130]`，验证了客服派发记录可用。本地参考宿主显式授予集合访问权限，所得分数适用于冻结的文档索引。[外部客服回放记录](../evals/evidence_blog_blind.json)

在每种本地对照中，两种任务存储均派发了全部八次有授权的查询。事先确定的 8,192 字节对照与 1,024 字节运行使用相同的小节、候选上限、问题和答题器。

| 检索方式 | 两种预算下的前三命中 | 1,024 字节下进入上下文 | 8,192 字节下进入上下文 |
| --- | ---: | ---: | ---: |
| 全文，原问 | 4/6 | 2/6 | 5/6 |
| 全文，改写 | 4/6 | 2/6 | 5/6 |
| 向量，原问 | 4/6 | 0/6 | 4/6 |
| 向量，改写 | 3/6 | 0/6 | 4/6 |

各组在两种预算下均为 **0/6** 个有充分依据的答案、**2/2** 个正确拒答。1,024 字节时答题器未提供引用，8,192 字节时各组均提供一条依据不足的引用。8,192 字节的全文原问对照中，H03 的充分证据排名第四并进入上下文，H04 的充分证据未进入前五候选。已有充分证据的可回答题中，四题未作答。H05 的引用确实来自可见证据，但摘录的句子缺少所问信息。

## 托管模型与持久记忆

Windows 桌面端的提供方适配器复用 SQLite、全文检索、原问这组主评测回调中实际送给模型的证据，回放了四道预先选定的题。`deepseek-v4.1-flash` 的两道可回答题均给出有充分依据的引用，两道缺少依据的问题中一题正确拒答，一题因传输错误计为失败。这组小样本测量答题器如何使用已有证据。提供方只收到四道编写题及核验过的公开片段。[桌面回放入口](../../../apps/desktop/src-tauri/src/integrations/models/evidence_eval.rs) · [回复评分器](../evals/evidence_hosted.py)

求职偏好用例在两种任务存储上分别启动四次原生运行时。重启后，在有授权的新会话中读到修订 1 的亚洲时区偏好和修订 2 的欧洲时区纠正，并保留来源任务与会话。修订 3 执行遗忘。之后的回调看不到偏好，包括回到原会话但未授权历史的情况。其他账号、错误主题及缺少记忆授权也均看不到记忆。其他账号的修改返回 `not_found`，旧修订修改返回 `conflict`。重放旧命令返回原修订 1 的回执，修订 3 的遗忘标记仍然生效。确定性回调根据实际收到的证据在两个合成岗位中选择。[记忆回放](../evals/memory_lifecycle.py)

## 在仓库中复验

先安装当前平台的 wheel，并准备包含 `initdb` 和 `pg_ctl` 的 PostgreSQL 发行包。将 `$pgBin` 设为它的 `bin` 目录。运行器创建受密码保护的临时回环集群和临时 SQLite 数据库。以下命令可离线校验标签、测试评分器并运行全文评测。[安装 Python SDK](../README.zh-CN.md)

```powershell
python -m pip install "psycopg[binary]==3.2.13"
$pgBin = 'target/retrieval-pg17/bin'
python -I sdk/python/evals/evidence.py --check-fixture
python -I -m unittest discover -s sdk/python/tests -p test_evidence_evaluation.py -v
python -I scripts/test-postgres.py --bin $pgBin --evaluate-evidence --lexical-only --report target/evidence-evaluation/lexical.json
```

向量对照还需要 PostgreSQL 可加载 pgvector，以及固定版本的 ONNX 权重和分词器。外部留出题使用 `target/retrieval-public-corpus.json` 保存的原文。`--blog-cache` 离线读取该文件并要求与冻结快照一致。省略该参数只运行主评测。[编码器下载与公开语料快照](retrieval.zh-CN.md#公开检索复验)

```powershell
python -I scripts/test-postgres.py --bin $pgBin --evaluate-evidence --onnx target/retrieval-bge-zh-quantized.onnx --tokenizer target/retrieval-bge-zh-tokenizer.json --blog-cache target/retrieval-public-corpus.json --report target/evidence-evaluation/extended.json
python -I scripts/test-postgres.py --bin $pgBin --evaluate-evidence --onnx target/retrieval-bge-zh-quantized.onnx --tokenizer target/retrieval-bge-zh-tokenizer.json --blog-cache target/retrieval-public-corpus.json --max-bytes 8192 --report target/evidence-evaluation/extended-wide.json
```

`target/evidence-evaluation/` 下的报告记录出处、原文与片段排名、实际上下文、引用、任务 ID、耗时和首次失败计数。为每种预算指定单独的报告路径，并保留托管模型回复对应的原始矩阵文件。

```powershell
python -I sdk/python/evals/evidence_hosted.py --matrix target/evidence-evaluation/report.json --replies target/evidence-evaluation/hosted-replies.json --report target/evidence-evaluation/hosted-score.json
```

评分器离线读取已保存的回复，并核对矩阵和评测材料的摘要。输入来自原始本地矩阵和默认跳过的桌面提供方测试。如果要采集新的托管模型回复，先选定桌面端配置的模型，把 `LUNIMA_EVAL_EVIDENCE` 设为对应矩阵，再把 `LUNIMA_EVAL_REPORT` 指向新文件。显式运行 `cargo test --locked -p lunima-desktop assess_hosted_evidence -- --ignored` 时，该测试会发出四次实际请求。[桌面模型评测配置](observability.zh-CN.md#慢模型调用与限流)
