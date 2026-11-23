"""Try one private Weixin ClawBot conversation with a disposable Lunima workspace."""
import argparse
import base64
import getpass
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import time
from urllib import error, parse, request


API = "https://ilinkai.weixin.qq.com"
BASE_INFO = {"channel_version": "3.0.0/lunima-0.4.0", "bot_agent": "Lunima/0.4.0"}
ROOT = Path(__file__).resolve().parents[2]


class NoRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def official_origin(url):
    parts = parse.urlsplit(url)
    host = parts.hostname or ""
    if (parts.scheme != "https" or not host.endswith(".weixin.qq.com") or
            parts.username or parts.password or parts.port not in (443, None)):
        raise ValueError("Unrecognized Weixin API origin")
    return "https://" + host


def call(origin, method, *, body=None, token=None, query=None, timeout=45):
    url = official_origin(origin) + "/ilink/bot/" + method
    if query:
        url += "?" + parse.urlencode(query)
    headers = {"iLink-App-Id": "bot", "iLink-App-ClientVersion": str(3 << 16)}
    data = None
    if body is not None:
        headers.update({"Content-Type": "application/json", "AuthorizationType": "ilink_bot_token",
                        "X-WECHAT-UIN": base64.b64encode(str(secrets.randbits(32)).encode()).decode()})
        if token:
            headers["Authorization"] = "Bearer " + token
            body = {**body, "base_info": BASE_INFO}
        data = json.dumps(body, ensure_ascii=False).encode("utf-8")
    try:
        with request.build_opener(NoRedirect()).open(request.Request(url, data, headers), timeout=timeout) as res:
            result = json.load(res)
    except error.HTTPError as exc:
        raise RuntimeError(f"{method}: HTTP {exc.code}") from None
    except error.URLError:
        raise RuntimeError(f"{method}: network connection failed") from None
    if result.get("ret", 0) or result.get("errcode", 0):
        raise RuntimeError(f"{method}: ret={result.get('ret')}, errcode={result.get('errcode')}")
    return result


def binding_code():
    data = call(API, "get_bot_qrcode", body={"local_token_list": []}, query={"bot_type": 3})
    if not data.get("qrcode") or not data.get("qrcode_img_content"):
        raise RuntimeError("Weixin did not return a binding code")
    return data


def bind_self(folder):
    try:
        import qrcode
    except ImportError:
        raise SystemExit('Phone pairing needs a local QR renderer: python -m pip install "qrcode[pil]==8.2"') from None
    code = binding_code()
    qr_path = folder / "weixin-binding.png"
    qrcode.make(code["qrcode_img_content"]).save(qr_path)
    print(f"Scan your own Weixin binding code: {qr_path}", flush=True)
    origin, pin = API, None
    deadline = time.monotonic() + 240
    while time.monotonic() < deadline:
        query = {"qrcode": code["qrcode"]}
        if pin:
            query["verify_code"] = pin
        result = call(origin, "get_qrcode_status", query=query)
        status = result.get("status", "")
        if status == "confirmed":
            return (official_origin(result.get("baseurl") or origin), result["bot_token"],
                    result["ilink_user_id"], result["ilink_bot_id"])
        if status == "scaned_but_redirect":
            origin = official_origin("https://" + result["redirect_host"])
        elif "need_verifycode" in status:
            pin = getpass.getpass("Enter the PIN shown in Weixin in this local terminal: ")
        elif status not in ("wait", "scaned"):
            raise RuntimeError(f"Binding stopped ({status}). Start a new trial from your terminal.")
        time.sleep(1)
    raise TimeoutError("Binding expired")


def accepts(msg, peer, bot, phrase):
    if (msg.get("message_type") != 1 or msg.get("message_state") == 1
            or msg.get("group_id") or msg.get("from_user_id") != peer
            or msg.get("to_user_id") not in (None, "", bot) or not msg.get("context_token")
            or not (msg.get("message_id") or msg.get("client_id"))):
        return False
    items = msg.get("item_list") or []
    if len(items) != 1 or items[0].get("type") != 1:
        return False
    text = (items[0].get("text_item") or {}).get("text")
    return isinstance(text, str) and text.strip() == phrase


def make_reply(binary, workspace, message):
    cli = [str(binary), "--workspace", str(workspace)]
    incoming = message.get("message_id") or message["client_id"]
    key = hashlib.sha256(json.dumps([message["from_user_id"], str(incoming)]).encode()).hexdigest()

    def run(*args):
        return json.loads(subprocess.check_output(cli + list(args), timeout=12))

    with subprocess.Popen(cli + ["demo-serve"], stdout=subprocess.DEVNULL,
                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0)) as worker:
        try:
            deadline = time.monotonic() + 15
            while not (workspace / "endpoint.json").is_file():
                if worker.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("Lunima executor did not start")
                time.sleep(0.05)
            task = run("submit", "--goal", "offline-only", "--command-id", key)["task"]
            while True:
                view = run("show", task)
                if view["state"] == "completed":
                    break
                if view["state"] not in ("accepted", "running") or time.monotonic() >= deadline:
                    raise RuntimeError("Lunima did not deliver the sample draft")
                time.sleep(0.05)
            draft = run("read-draft", task)
        finally:
            worker.terminate()
            worker.wait(timeout=8)
    # A phone cannot open the desktop draft's relative paths. Preserve the source labels.
    body = re.sub(r"\[([^\]\n]+)\]\(\.\./materials/[AB]\.md#[^)\n]+\)", r"\1", draft)
    return {"from_user_id": "", "to_user_id": message["from_user_id"], "client_id": "lunima-" + key[:32],
            "message_type": 2, "message_state": 2, "context_token": message["context_token"],
            "item_list": [{"type": 1, "text_item": {"text": body}}]}


def run_trial(mode, binary):
    if mode == "probe":
        binding_code()
        print("Weixin iLink returned a binding code and QR content (no account bound).")
        return
    if not binary.is_file():
        raise FileNotFoundError("Build the local host first: cargo build --locked -p lunima-local")
    with tempfile.TemporaryDirectory(prefix="lunima-weixin-") as temp:
        folder = Path(temp)
        workspace = folder / "workspace"
        phrase = "Lunima 联调 " + secrets.token_hex(3)
        if mode == "replay":
            sample = {"from_user_id": "fixture-owner", "to_user_id": "fixture-bot", "message_id": 42,
                      "message_type": 1, "context_token": "fixture-conversation",
                      "item_list": [{"type": 1, "text_item": {"text": phrase}}]}
            for change in ({"from_user_id": "other"}, {"group_id": "other"}, {"context_token": ""}, {"message_type": 2}):
                assert not accepts({**sample, **change}, "fixture-owner", "fixture-bot", phrase)
            assert accepts(sample, "fixture-owner", "fixture-bot", phrase)
            reply = make_reply(binary, workspace, sample)
            assert reply["to_user_id"] == sample["from_user_id"] and reply["context_token"] == sample["context_token"]
            text = reply["item_list"][0]["text_item"]["text"]
            assert "B#login" in text and "../materials/" not in text
            print("Replayed private text -> Lunima -> cited draft in the originating reply envelope.")
            return
        origin, token, peer, bot = bind_self(folder)
        if not all((token, peer, bot)):
            raise RuntimeError("Binding did not identify both participants")
        print(f"Send this phrase in your bound ClawBot chat: {phrase}", flush=True)
        cursor = ""
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            updates = call(origin, "getupdates", body={"get_updates_buf": cursor}, token=token)
            for message in updates.get("msgs") or []:
                if accepts(message, peer, bot, phrase):
                    reply = make_reply(binary, workspace, message)
                    call(origin, "sendmessage", body={"msg": reply}, token=token)
                    print("Weixin accepted the private reply. Check its draft and citations on your phone.")
                    return
            cursor = updates.get("get_updates_buf", cursor)
        raise TimeoutError("No matching private test message arrived")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["probe", "replay", "self-chat"])
    parser.add_argument("--binary", type=Path, default=ROOT / "target" / "debug" / ("lunima.exe" if os.name == "nt" else "lunima"))
    args = parser.parse_args()
    run_trial(args.mode, args.binary.resolve())
