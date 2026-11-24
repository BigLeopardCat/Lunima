# QQ group mentions with Tencent’s Python SDK

English · [简体中文](README.zh-CN.md)

This standalone host turns a QQ group mention into a Lunima draft. Tencent’s `qq-botpy` provides `GroupMessage` and the `on_group_at_message_create` callback. The host chooses which groups can submit, binds each allowed group to its own Lunima principal and conversation, and grants access to that group’s local guide. Lunima records the task, its read receipt, and the resulting draft. [Tencent’s group-mention example](https://github.com/tencent-connect/botpy/blob/v1.2.1/examples/demo_group_reply_text.py) · [Sample host](host.py)

The app ID comes from host configuration. The callback uses the group OpenID and message ID from the SDK object. The message body is only the task goal. The tuple of app ID, group OpenID, and QQ message ID yields a stable `command_id`, including after a scheduler restart or a replay with a different gateway envelope ID. This example gives the group one shared principal. A host with per-member permissions must authenticate and scope those separately. [Host extension contract](../../docs/adr/0004-host-extensions.md)

The Windows app loads its bundled QQ workspace plugin. This sample runs as a separate Python host. The Python SDK also exposes MCP for a tool provider or task client in another language. A host still owns inbound event handling and must supply the trusted identity. For an outbound QQ write, the host needs to bind the exact recipient and payload, apply its review policy, and preserve the operation ID and provider receipt or unknown outcome for recovery. This replay exercises the local read and draft path. [Desktop QQ plugin](../../apps/desktop/qq-bot.md) · [MCP tool client](../../sdk/python/docs/mcp.md) · [MCP task server](../../sdk/python/docs/mcp-server.md)

## Run the offline replay

Use Python 3.11 or later in a virtual environment with the [Lunima 0.3.1 platform wheel](../../sdk/python/README.md#installation) installed. From the repository root in that environment, run the following commands.

```console
python -m pip install qq-botpy==1.2.1
python -I -m unittest discover -s examples/qq-botpy -v
```

The test feeds synthetic `GROUP_AT_MESSAGE_CREATE` payloads to the installed Tencent parser and passes the resulting objects to the callback. It checks that two groups and two bot accounts remain scoped even with reused message IDs. It verifies concurrent duplicate submissions, a changed-body conflict, one read receipt per draft, cross-group and cross-host access denial, and the same task and receipt after restarting Lunima. The terminal reports the test result, and the test removes its temporary SQLite database. Replay was verified on Windows x64 with Python 3.12.11, `qq-botpy` 1.2.1, and the installed Lunima 0.3.1 wheel. It uses synthetic messages, makes no Tencent requests, and sends no replies.
