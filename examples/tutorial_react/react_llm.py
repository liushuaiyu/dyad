import json
import os
import urllib.request


def call(payload: str) -> str:
    # payload = 请求体 JSON 字符串；返回 assistant content
    req = json.loads(payload)
    body = json.dumps({
        "model": req.get("model", "deepseek-chat"),
        "temperature": req.get("temperature", 0),
        "response_format": {"type": "json_object"},
        "messages": req["messages"],
    }).encode("utf-8")
    key = os.environ["DEEPSEEK_API_KEY"]
    r = urllib.request.Request(
        "https://api.deepseek.com/chat/completions",
        data=body,
        headers={"Authorization": "Bearer " + key, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(r, timeout=120) as resp:
        d = json.loads(resp.read())
    return d["choices"][0]["message"]["content"]


def calc(expr: str):
    # eval 不带 globals 时从调用者帧继承；跨 FFI 直调无 Python 帧
    # （SystemError: frame does not exist），故必须在 Python 函数体内 eval
    return eval(expr)
