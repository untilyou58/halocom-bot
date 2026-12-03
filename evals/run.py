"""Chạy bộ tình huống trong scenarios.json qua API và chấm tự động.

    BASE_URL=http://localhost:8787 ADMIN_TOKEN=... python evals/run.py

Biến môi trường:
    BASE_URL     mặc định http://localhost:8787
    ADMIN_TOKEN  để tạo tenant thử (hoặc truyền API_KEY của tenant có sẵn)
    PACE         số giây nghỉ giữa các lần gọi (dùng khi nhà cung cấp embedding giới hạn tần suất)

Mỗi lượt được chấm bằng so khớp chuỗi (all / any / none) và các cờ handoff, order.
So khớp chuỗi chỉ bắt được lỗi rõ ràng; hãy đọc cả câu trả lời được in ra.
Thoát với mã 1 nếu có lượt không đạt.
"""

import json
import os
import pathlib
import sys
import time
import urllib.error
import urllib.request

sys.stdout.reconfigure(encoding="utf-8")
BASE = os.environ.get("BASE_URL", "http://localhost:8787").rstrip("/")
PACE = float(os.environ.get("PACE", "0"))


def call(method, path, body=None, headers=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(
        BASE + path, data=data, method=method,
        headers={**(headers or {}), "content-type": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=300) as resp:
            text = resp.read().decode()
            return resp.status, json.loads(text) if text else None
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()


def check(expect, reply):
    answer = reply["answer"].lower()
    problems = []
    missing = [s for s in expect.get("all", []) if s.lower() not in answer]
    if missing:
        problems.append(f"thiếu {missing}")
    if "any" in expect and not any(s.lower() in answer for s in expect["any"]):
        problems.append(f"không có cụm nào trong {expect['any']}")
    found = [s for s in expect.get("none", []) if s.lower() in answer]
    if found:
        problems.append(f"có cụm bị cấm {found}")
    if "handoff" in expect and reply["handoff"] != expect["handoff"]:
        problems.append(f"handoff = {reply['handoff']}, mong đợi {expect['handoff']}")
    if "order" in expect and (reply["order"] is not None) != expect["order"]:
        problems.append("đã tạo đơn" if reply["order"] else "chưa tạo đơn")
    if "order_total" in expect and (reply["order"] or {}).get("total") != expect["order_total"]:
        problems.append(f"tổng đơn = {(reply['order'] or {}).get('total')}, mong đợi {expect['order_total']}")
    return problems


def main():
    spec = json.loads((pathlib.Path(__file__).parent / "scenarios.json").read_text(encoding="utf-8"))

    api_key = os.environ.get("API_KEY")
    if not api_key:
        status, tenant = call("POST", "/admin/tenants", {"name": "eval"}, {"x-admin-token": os.environ["ADMIN_TOKEN"]})
        if status != 200:
            sys.exit(f"không tạo được tenant: {status} {tenant}")
        api_key = tenant["api_key"]
    auth = {"Authorization": f"Bearer {api_key}"}

    _, notebook = call("POST", "/v1/notebooks", {"name": "eval", "instructions": spec["instructions"]}, auth)
    base = f"/v1/notebooks/{notebook['id']}"
    failed = total = 0
    try:
        for source in spec["sources"]:
            call("POST", base + "/sources/text", source, auth)
            time.sleep(PACE)
        for _ in range(300):
            _, sources = call("GET", base + "/sources", headers=auth)
            if all(s["status"] != "processing" for s in sources):
                break
            time.sleep(1)
        bad = [(s["title"], s["error"]) for s in sources if s["status"] != "ready"]
        if bad:
            sys.exit(f"nạp nguồn thất bại: {bad}")

        for conversation in spec["conversations"]:
            print(f"\n===== {conversation['name']} =====", flush=True)
            conversation_id = None
            for turn in conversation["turns"]:
                time.sleep(PACE)
                total += 1
                status, reply = call("POST", base + "/chat", {
                    "message": turn["say"], "conversation_id": conversation_id, "citation_markers": False,
                }, auth)
                print(f"\nKH : {turn['say']}")
                if status != 200:
                    failed += 1
                    print(f"  KHÔNG ĐẠT: HTTP {status} {reply}", flush=True)
                    continue
                conversation_id = reply["conversation_id"]
                print(f"BOT: {reply['answer']}")
                if reply["order"]:
                    print(f"  đơn hàng: {reply['order']}")
                problems = check(turn.get("expect", {}), reply)
                failed += bool(problems)
                print("  ĐẠT" if not problems else "  KHÔNG ĐẠT: " + "; ".join(problems), flush=True)
    finally:
        call("DELETE", base, headers=auth)

    print(f"\n{total - failed}/{total} lượt đạt")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
