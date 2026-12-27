"""把 lm-detector（npx lmfpd --output report.json）的报告交给网关。先在界面里打开「指纹报告」插件，
再建一把「检测」密钥，放进环境变量 ELAINA_KEY。重复交同一份报告不会多出记录。
用法：python fingerprint_import.py report.json 渠道编号 [账号编号] [参考库日期]"""
import hashlib, json, os, sys, urllib.error, urllib.request

URL = os.environ.get("ELAINA_URL", "http://127.0.0.1:8417")
path, channel = sys.argv[1], int(sys.argv[2])
account = int(sys.argv[3]) if len(sys.argv) > 3 else 0
with open(path, encoding="utf-8") as file:
    data = json.load(file)

found = []
for report in data.get("results", [data]):  # 一次测多个模型时是一组报告
    # 报告里没有参考库的日期，只有它的哈希。
    bank = sys.argv[4] if len(sys.argv) > 4 else (report["bank"].get("reference_sha256") or "未写")[:12]
    for turn in report["rounds"]:
        ranking = (turn.get("analysis") or {}).get("results")
        if not ranking:
            print(f"第 {turn['index']} 轮没有排名，跳过：{turn.get('error')}", file=sys.stderr)
            continue
        key = hashlib.sha256(json.dumps(turn["outputs"], sort_keys=True).encode()).hexdigest()[:32]
        found.append({"detector": "ft-fingerprint", "version": 1, "created_ms": turn["finishedAt"], "channel_id": channel,
                      "account_id": account, "model": report["request"]["model"], "verdict": "ranking",
                      "top": [{"model": one["model"], "score": one["score"]} for one in ranking[:5]],
                      "challenges": turn["analysis"]["used_outputs"], "built_at": bank, "sample": None, "dedup_key": key})
if not found:
    sys.exit("报告里没有能用的排名")
request = urllib.request.Request(URL + "/api/findings", json.dumps(found).encode(),
                                 {"authorization": "Bearer " + os.environ["ELAINA_KEY"], "content-type": "application/json"})
try:
    with urllib.request.urlopen(request, timeout=30) as reply:
        print(f"交了 {json.load(reply)['saved']} 轮结果")
except urllib.error.HTTPError as refused:
    sys.exit(f"网关拒收（{refused.code}）：{refused.read().decode()}")
