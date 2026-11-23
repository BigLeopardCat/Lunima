# 参与 Lunima 开发

[English](CONTRIBUTING.md) · 简体中文

## 提交与评审

一次提交解决一个可以独立说明和验证的问题。行为变更、对应的回归用例和受影响的使用说明放在一起。依赖变更时一并提交 `Cargo.lock`。

Git 提交消息统一使用英文 Conventional Commits。标题采用 `type(scope): description`，范围可省略。用英文祈使句说明这次改动做了什么。可选的正文、页脚及 `BREAKING CHANGE:` 说明也使用英文。使用 squash merge 时，最终写入历史的标题和正文遵循同一约定。

```text
fix(demo): decode client output as UTF-8

Read native stdout as UTF-8 so Windows PowerShell can parse the task
receipt when the console uses a different code page.
```

功能用 `feat`，修复用 `fix`，其他常见类型有 `test`、`docs`、`refactor` 和 `ci`。省略范围的例子是 `docs: explain how to reconnect after a restart`。

PR 描述写明触发条件、用户可见的结果，以及实际运行的检查。修复问题时给出能复现它的输入。改变任务语义、持久化或授权时，在同一项改动中更新对应的[运行约定](docs/task-lifecycle.zh-CN.md)或 ADR。

## 文档语言

英文是项目文档的主要语言。英文页沿用标准路径（例如 `README.md`），简体中文页在同目录使用 `README.zh-CN.md` 这样的文件名。两页标题下都放语言切换入口。相关文档已有翻译时，链接指向读者当前使用的语言。命令、API、运行约定和验收条件有变化时同步更新两版。需要复现结果时，保留测试输入和界面标签的原文。

运行 `python -I scripts/check-docs.py` 可检查双语文档是否成对、项目内链接和章节引用能否跳转。CI 会运行同一项检查。

## 代码风格与实现约定

- Rust 遵循项目的 2024 edition 和 rustfmt 默认格式。运行 `cargo fmt --all` 整理代码。Clippy 检查库、命令行程序和测试。PowerShell 使用四个空格缩进，YAML 使用两个。
- `crates/lunima-core` 定义公开接口，`src/kernel/` 负责持久执行、授权和回执。`crates/lunima-local` 提供本地协议、样例工具和 CLI。`apps/desktop` 包含 React 前端及 `src-tauri` 窗口宿主。
- 文件、数据库和外部输入的失败通过 `Result` 传递，在任务状态或 CLI 边界给出可定位的错误。任务状态和事件在同一事务提交，派发记录提交后再调用工具。重试沿用已记录的操作编号。

## 选择测试

产品行为评测与内核契约分别运行。在干净环境安装本次 wheel 后，`python -I sdk/python/evals/run.py --report target/agent-behavior.json` 输出固定数据集的逐例结果，失败返回非零状态。MCP 测试需要给这个环境安装该 wheel 的 `mcp` extra，使用独立服务进程或回环 HTTP，不需要第三方账户。[行为评分与替换模型](sdk/python/docs/evaluation.zh-CN.md)

从行为的风险选最小能发现回归的测试。正在开发的用例可以用 `cargo test --locked <测试名>` 单独运行。

| 要验证的行为 | 验证方式 |
| --- | --- |
| 纯逻辑或参数校验 | 在模块内写单元测试，覆盖会改变结果的边界输入 |
| 授权、事务、重复提交和恢复 | 用临时目录、真实 SQLite 和受控宿主调用内核，核对状态、事件及实际写入次数 |
| 客户端退出、重连和演示输出 | 启动独立进程，按任务编号读取回执并打开落地文件。样例草稿的每条来源要能定位到原文小节 |

基础交付与 Windows PowerShell 5.1 的中文输出由[工作流测试](crates/lunima-local/tests/workflow.rs)覆盖。修改目标、取消、重发控制指令及迟到的工具回执由[任务控制测试](crates/lunima-local/tests/task_controls.rs)覆盖。写入后的真实进程中断与人工核实由[恢复测试](crates/lunima-local/tests/recovery.rs)覆盖。日常回归使用固定模型，真实模型的质量由[首个任务的验收材料](docs/first-workflow.zh-CN.md)单独复核。

SQLite 与 PostgreSQL 共用[并行调度测试](crates/lunima-core/tests/parallel.rs)、[双向协作测试](crates/lunima-core/tests/agents.rs)、[一次性跟进测试](crates/lunima-core/tests/follow_ups.rs)以及[目标修订、记忆和后台检查测试](crates/lunima-core/tests/agent_runtime.rs)。单独复验 SQLite 跟进可运行 `cargo test --locked -p lunima-core --features sqlite --test follow_ups`。PostgreSQL 回归使用专用的空测试库。设置 `LUNIMA_TEST_DATABASE_URL` 后运行 `cargo test --locked -p lunima-core --no-default-features --features postgres-store --test parallel --test follow_ups --test agents --test agent_runtime -- --ignored`。本机已有 PostgreSQL 工具时也可运行 `python scripts/test-postgres.py --bin <PostgreSQL-bin目录>` 创建临时库并复验嵌入示例。

## 运行检查

Python SDK 使用 `src` 布局和独立的原生 Cargo 锁文件。在仓库根目录用 `python -m pip install --group sdk/python/pyproject.toml:dev` 安装开发工具（pip 25.1+）。运行 `ruff check sdk/python`、`ruff format --check sdk/python` 和 `mypy --config-file sdk/python/pyproject.toml sdk/python/src/lunima`。原生桥接用 `cargo clippy --locked --manifest-path sdk/python/native/Cargo.toml --all-targets -- -D warnings` 检查。

用 `python -m build --outdir target/python-dist sdk/python` 打源码包并从源码包重建 wheel。CI 的 Linux x86_64 构建环境为 Ubuntu 24.04，安装 `patchelf` 并设置 `MATURIN_PEP517_ARGS="--compatibility manylinux_2_39"`，由 Maturin 检查 glibc 版本要求并处理动态库。Windows 使用原生 x64 编译工具链。以 `twine check --strict "target/python-dist/*"` 验证元数据，再在独立环境安装 wheel。运行 `python -I -m unittest discover -s sdk/python/tests -v` 复验 SQLite。使用该环境的 Python 运行 `scripts/test-postgres.py --bin <PostgreSQL-bin目录> --python-sdk` 会在独立 PostgreSQL 实例上复验相同契约。[发行物与安装](sdk/python/README.zh-CN.md)

Windows 桌面改动运行 `./scripts/check.ps1 -Desktop`，包含 TypeScript 检查、Vite 生产构建和真实 WebView2 窗口回归。窗口测试使用临时工作区，覆盖中文组合输入的回车事件、对话重开、模型选择、请求重叠和取消。前端依赖由 `apps/desktop/package-lock.json` 锁定。首次在 `apps/desktop/` 运行 `npm ci` 后，`npm run desktop:dev` 启动热更新窗口，`npm run desktop:package` 构建 Windows 安装包。

安装 Python wheel 后，可运行 `python -I scripts/test-host-checkpoint.py -v` 验证检查点。该用例默认使用临时 SQLite，指定 `LUNIMA_TEST_DATABASE_URL` 时使用专用 PostgreSQL 测试库。它在两个任务暂停后让另一对话复用唯一的执行槽，再更换宿主进程与模型，核对取消、重复放行和实际工具调用次数。PostgreSQL 的 `--python-sdk` 检查包含此用例。

桌面模型回归启动一个本机 HTTP 服务，检查两轮请求中的模型 ID、消息内容、新对话隔离以及断线后的调用次数。QQ 与 Gmail 使用测试凭据。Windows 原生测试覆盖 DPAPI、OAuth 回调校验和单次邮件预览的 MIME 请求。真实账号授权、手机收发和线上模型质量单独验收。

发行方为 Lunima 注册 Google Cloud 桌面 OAuth 客户端并启用 Gmail API 后，构建前将环境变量 `LUNIMA_GOOGLE_OAUTH_CLIENT_FILE` 指向该客户端 JSON 的绝对路径，再执行 `npm --prefix apps/desktop run desktop:package`。构建只嵌入验证过的桌面客户端 ID 和客户端密钥。Google 将桌面客户端视作公开客户端，用户授权采用系统浏览器、PKCE 和回环地址。客户端文件保存在源码库外，由发行方管理。未指定此变量的构建支持导入个人客户端及沿用旧版已保存的配置。

Windows 安装器的升级回归使用两个发行版。构建旧版后先备份 `target/release/nsis/x64` 和 `target/release/lunima-desktop.exe`，再构建新版。运行 `./apps/desktop/tests/upgrade.ps1 -PreviousSource <旧版NSIS目录> -PreviousBinary <旧版exe>`。脚本用独立的安装标识和临时目录走普通交互升级，核对旧卸载器的执行标记、程序版本、原安装路径、对话、草稿、主题及连接凭据。`-Screenshots <目录>` 可保存实际安装窗口。

在仓库根目录运行以下命令，按顺序检查格式、Clippy 和 Cargo 测试，任何一项失败都会返回错误。

```powershell
./scripts/check.ps1
```

也可从任意 shell 分别运行 `cargo fmt --all --check`、`cargo clippy --locked --all-targets -- -D warnings` 和 `cargo test --locked`。GitHub Actions 在 PR 和推送到 `main` 时，在 Windows 与 Ubuntu 上调用同一脚本。想保留一份草稿和事件供人工检查，可在 Windows 运行 [scripts/demo.ps1](scripts/demo.ps1)。
