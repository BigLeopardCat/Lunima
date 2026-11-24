# 使用腾讯 Python SDK 接收 QQ 群聊 @

[English](README.md) · 简体中文

这个独立宿主把 QQ 群聊中的 @ 消息变成 Lunima 草稿。腾讯的 `qq-botpy` 提供 `GroupMessage` 和 `on_group_at_message_create` 回调。宿主决定哪些群可以提交任务，为每个群绑定独立的 Lunima 主体和会话，并只授权读取该群的本地指南。Lunima 保存任务、读取回执和最终草稿。[腾讯群聊 @ 示例](https://github.com/tencent-connect/botpy/blob/v1.2.1/examples/demo_group_reply_text.py) · [示例宿主](host.py)

App ID 来自宿主配置，群 OpenID 和消息 ID 来自 SDK 对象。消息正文只作为任务目标。App ID、群 OpenID 和 QQ 消息 ID 共同生成稳定的 `command_id`。调度器重启，或同一条消息以不同网关事件 ID 重放时，命令 ID 都保持不变。示例中同一群共用一个主体。宿主若要区分群成员权限，需要独立验证身份和限定访问范围。[宿主扩展契约](../../docs/adr/0004-host-extensions.zh-CN.md)

Windows 应用当前加载随应用提供的 QQ 工作区插件。这个示例作为独立的 Python 宿主运行。Python SDK 也支持其他语言通过 MCP 提供工具或操作任务。入站事件仍由宿主接入并绑定可信身份。若要向 QQ 写入，宿主须绑定准确的收件目标和内容，按策略确认，并保留操作 ID 与平台回执或未知状态，以供恢复核对。这次回放验证本地读取和草稿路径。[桌面 QQ 插件](../../apps/desktop/qq-bot.zh-CN.md) · [MCP 工具客户端](../../sdk/python/docs/mcp.zh-CN.md) · [MCP 任务服务](../../sdk/python/docs/mcp-server.zh-CN.md)

## 运行离线回放

使用 Python 3.11 或更高版本，在虚拟环境中安装对应平台的 [Lunima 0.3.1 wheel](../../sdk/python/README.zh-CN.md)。在该环境中从仓库根目录运行以下命令。

```console
python -m pip install qq-botpy==1.2.1
python -I -m unittest discover -s examples/qq-botpy -v
```

测试把合成的 `GROUP_AT_MESSAGE_CREATE` 事件交给已安装的腾讯 SDK 解析，再把生成的对象传给回调。两组群聊和两个 bot 账号复用消息 ID 时，各自的任务互不串用。测试还核对并发重复提交、正文变更引发的冲突、草稿各只有一条读取回执、跨群和跨宿主访问被拒，以及 Lunima 重启后仍返回原任务及回执。终端显示测试结果，测试结束后清理临时 SQLite 数据库。已在 Windows x64 上使用 Python 3.12.11、`qq-botpy` 1.2.1 和安装后的 Lunima 0.3.1 wheel 验证。回放使用合成消息，无需访问腾讯服务，也不会发送回复。
