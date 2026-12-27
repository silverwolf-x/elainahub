"""外部检测器示例：按游标读新事实，把可疑的写回结论。
先在界面里建一把「检测」密钥，放进环境变量 ELAINA_KEY。用任务计划程序定时跑它。"""
import json, os, pathlib, urllib.request

URL = os.environ.get("ELAINA_URL", "http://127.0.0.1:8417")
CURSOR = pathlib.Path(__file__).with_suffix(".cursor")

def call(path, body=None):
    headers = {"authorization": "Bearer " + os.environ["ELAINA_KEY"], "content-type": "application/json"}
    data = None if body is None else json.dumps(body).encode()
    with urllib.request.urlopen(urllib.request.Request(URL + path, data, headers), timeout=30) as reply:
        return json.load(reply)

after = int(CURSOR.read_text()) if CURSOR.exists() else 0
while (page := call(f"/api/facts?after={after}&limit=1000"))["items"]:
    found = [{"detector": "my-detector", "version": 1, "created_ms": f["time_ms"], "channel_id": f["channel_id"],
              "account_id": f["account_id"], "model": f["model_sent"], "verdict": "signal", "kind": "short_reasoning",
              "detail": "推理 token 正好是 516", "sample": [f["request_id"], f["seq"]],
              "dedup_key": f"{f['request_id']}:{f['seq']}"}
             for f in page["items"] if f["reasoning_tokens"] == 516]
    for at in range(0, len(found), 100):
        call("/api/findings", found[at:at + 100])
    after = page["next"]
    CURSOR.write_text(str(after))
