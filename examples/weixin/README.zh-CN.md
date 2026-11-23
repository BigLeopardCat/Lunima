# 在微信私聊试用一次 Lunima

[English](README.md) · 简体中文

这个一次性示例连接微信的 ClawBot 对话。扫码者在自己的机器人私聊里发送本次口令，脚本显式启动 `lunima demo-serve`，在新的临时工作区用固定响应比较两份样例材料，把实际草稿作为文本回到原对话，随后退出。手机上能看到草稿里的来源标签，文件留在本机。该示例对应腾讯公开的 iLink 文本消息与本人扫码流程。[腾讯微信渠道协议](https://github.com/Tencent/openclaw-weixin/blob/main/docs/protocol_zh_CN.md)

在仓库根目录，可以分别检查官方入口和本地工具循环。

```powershell
python examples/weixin/trial.py probe
cargo build --locked -p lunima-local
python examples/weixin/trial.py replay
```

`probe` 通过 HTTPS 验证腾讯能否返回配对码和展示内容，随后丢弃它们。`replay` 用一条模拟入站消息启动真实 CLI 和 SQLite 执行器，核对草稿、收件人和回复上下文。回放可离线运行。

## 在手机上收发一条消息

本机 Python 需要二维码渲染库。可以用单独的虚拟环境安装它。运行下列命令后，用本人手机扫描终端列出的本地 PNG，再把终端显示的一次性口令发给微信里的 ClawBot。

```powershell
python -m pip install "qrcode[pil]==8.2"
python examples/weixin/trial.py self-chat
```

腾讯若要求校验码，在运行示例的本机终端输入。收到本人私聊的口令后，示例只回复这条入站消息，并回传其 `context_token`。绑定令牌在进程内使用，临时二维码和本次任务工作区在程序退出时清理。手机收到含 `A#offline`、`B#login` 的草稿才算真机收发通过。
