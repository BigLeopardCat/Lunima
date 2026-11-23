# Weixin direct-message trial

English · [简体中文](README.zh-CN.md)

This one-time example connects a Weixin (WeChat) ClawBot direct message to Lunima. The person who scans the QR code sends a one-time phrase in their own bot chat. The script explicitly starts `lunima demo-serve` in a fresh temporary workspace, compares two sample documents using deterministic responses, and sends the resulting draft as text to the same chat before exiting. The phone displays the source labels in the draft. Files are kept locally for the duration of the trial. The example uses Tencent’s public iLink text-message and personal QR-pairing flow. [Tencent Weixin channel protocol, in Chinese](https://github.com/Tencent/openclaw-weixin/blob/main/docs/protocol_zh_CN.md)

From the repository root, check the official pairing endpoint and the local tool loop independently.

```powershell
python examples/weixin/trial.py probe
cargo build --locked -p lunima-local
python examples/weixin/trial.py replay
```

`probe` makes an HTTPS request to verify that Tencent returns a pairing code and content to display, then discards both. `replay` starts the real CLI and SQLite executor with a simulated inbound message and checks the draft, recipient, and reply context. The replay runs offline.

## Test on a phone

The local Python environment needs a QR-code renderer. You can install it in a separate virtual environment. Run the commands below, scan the local PNG identified in the terminal with your own phone, and send the terminal’s one-time phrase to ClawBot in Weixin.

```powershell
python -m pip install "qrcode[pil]==8.2"
python examples/weixin/trial.py self-chat
```

If Tencent requests a verification code, enter it in the local terminal running the example. The script replies only to the matching inbound message from the paired user’s direct chat and sends back that message’s `context_token`. It keeps the binding token in process memory and cleans up the temporary QR code and task workspace on exit. The live test passes when the phone receives a draft containing `A#offline` and `B#login`.
