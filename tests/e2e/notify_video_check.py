"""End-to-end checks for notification places (shop Page, Telegram groups, kinds,
errors) and the web side of auto video editing (chunked upload, media links,
jobs, quota, "video ready" notices). Runs against the isolated test stack; the
video worker itself is simulated with SQL here (it has its own tests).

Usage: python notify_video_check.py <path to .env>
"""
import hashlib
import hmac
import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timedelta, timezone

BASE = "http://localhost:8799"
MOCK = "http://localhost:9009"
ENV = dict(line.split("=", 1) for line in open(sys.argv[1], encoding="utf-8").read().splitlines() if "=" in line and not line.startswith("#"))
ADMIN = {"x-admin-token": ENV["ADMIN_TOKEN"]}
results = []


def call(method, path, body=None, token=None, headers=None, raw=None, expect=None):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    req = urllib.request.Request(BASE + path, data=data, method=method)
    req.add_header("content-type", "application/octet-stream" if raw is not None and not path.startswith("/webhooks") else "application/json")
    if token:
        req.add_header("authorization", "Bearer " + token)
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=120) as resp:
            status, body_bytes, hdrs = resp.status, resp.read(), dict(resp.headers)
    except urllib.error.HTTPError as e:
        status, body_bytes, hdrs = e.code, e.read(), dict(e.headers)
    text = body_bytes.decode(errors="replace")
    payload = json.loads(text) if text[:1] in ("[", "{") else text
    if expect is not None and status != expect:
        raise AssertionError(f"{method} {path} -> {status} {payload}")
    return status, payload, hdrs, body_bytes


def mock(path, body=None):
    req = urllib.request.Request(MOCK + path, data=json.dumps(body).encode() if body is not None else None, method="POST" if body is not None else "GET")
    req.add_header("content-type", "application/json")
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read())


def sql(query):
    out = subprocess.run(["docker", "exec", "halocom-test-db-1", "psql", "-U", "pancake", "-At", "-c", query], capture_output=True, text=True, encoding="utf-8")
    if out.returncode != 0:
        raise RuntimeError(out.stderr)
    return out.stdout.strip()


def check(name, ok, detail=""):
    results.append((name, bool(ok)))
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))


def wait_for(pred, seconds=60, step=1):
    end = time.time() + seconds
    while time.time() < end:
        value = pred()
        if value:
            return value
        time.sleep(step)
    return None


def log(pred):
    return [r for r in mock("/control/log") if pred(r)]


def webhook(entry_id, event):
    payload = json.dumps({"object": "page", "entry": [{"id": entry_id, "time": int(time.time() * 1000), "messaging": [event]}]}).encode()
    sig = hmac.new(ENV["FB_APP_SECRET"].encode(), payload, hashlib.sha256).hexdigest()
    return call("POST", "/webhooks/messenger", raw=payload, headers={"x-hub-signature-256": "sha256=" + sig, "content-type": "application/json"})


def login(user):
    return call("POST", "/auth/login", {"username": user, "password": "matkhau123"}, expect=200)[1]["token"]


def tg(update):
    mock("/control/tg_update", update)


def targets(token):
    return call("GET", "/v1/me/notify", token=token, expect=200)[1]["targets"]


# ---------- setup: one shop, two staff, one connected shop Page ----------
mock("/control/reset", {})
sfx = uuid.uuid4().hex[:6]
u1, u2 = "nv1" + sfx, "nv2" + sfx
call("POST", "/admin/users", {"shop": "Shop " + sfx, "username": u1, "password": "matkhau123"}, headers=ADMIN, expect=200)
tenant = sql(f"SELECT tenant_id FROM users WHERE username = '{u1}'")
call("POST", "/admin/users", {"tenant_id": tenant, "username": u2, "password": "matkhau123"}, headers=ADMIN, expect=200)
t1, t2 = login(u1), login(u2)
nb = call("POST", "/v1/notebooks", {"name": "AI " + sfx}, token=t1, expect=200)[1]
page = str(770000 + int(sfx[:4], 16) % 10000)
sql(f"INSERT INTO channels (id, tenant_id, notebook_id, kind, external_id, access_token, name) VALUES (gen_random_uuid(), '{tenant}', '{nb['id']}', 'messenger', '{page}', 'shop-page-token-{sfx}', 'Trang Shop {sfx}')")

s = call("GET", "/v1/me/notify", token=t1, expect=200)[1]
check("options list the shop's own Page", any(p["page_id"] == page and p["name"] == f"Trang Shop {sfx}" for p in s["options"]["shop_pages"]), s["options"])
check("options name the Telegram bot", s["options"]["telegram_bot"] == "halocom_test_bot", s["options"])
check("all four kinds offered", s["kinds"] == ["shoot", "publish", "digest", "video"], s["kinds"])

# ---------- Telegram group, linked by both staff ----------
group_chat = -int("4" + str(int(sfx, 16) % 10**8))
for tok, who in ((t1, u1), (t2, u2)):
    link = call("POST", "/v1/me/notify/link", {"channel": "telegram", "group": True}, token=tok, expect=200)[1]
    if tok == t1:
        check("group link uses startgroup", "?startgroup=HC-" in link["url"], link["url"])
    tg({"message": {"message_id": 5, "chat": {"id": group_chat, "type": "supergroup", "title": "Team " + sfx}, "from": {"id": 1, "first_name": who}, "text": f"/start@halocom_test_bot {link['code']}"}})
    got = wait_for(lambda: [t for t in targets(tok) if t["group"]], 20)
    check(f"group linked for {who}", got and got[0]["label"] == "Team " + sfx and got[0]["channel"] == "telegram", got)
check("group got a 'connected' message", log(lambda r: r["path"].endswith("/sendMessage") and r["body"]["chat_id"] == str(group_chat) and "kết nối nhóm" in r["body"]["text"]))
tg({"message": {"message_id": 6, "chat": {"id": group_chat, "type": "supergroup", "title": "Team"}, "from": {"id": 2}, "text": "chuyện phiếm trong nhóm"}})
time.sleep(3)
check("bot stays quiet on ordinary group chatter", not log(lambda r: r["path"].endswith("/sendMessage") and r["body"]["chat_id"] == str(group_chat) and "chuyện" in json.dumps(r["body"], ensure_ascii=False)) and
      len(log(lambda r: r["path"].endswith("/sendMessage") and r["body"]["chat_id"] == str(group_chat))) == 2)
tg({"message": {"message_id": 7, "chat": {"id": group_chat, "type": "supergroup", "title": "Team"}, "from": {"id": 2}, "text": "/lich@halocom_test_bot"}})
check("/lich in the group answers with the agenda", wait_for(lambda: log(lambda r: r["path"].endswith("/sendMessage") and r["body"]["chat_id"] == str(group_chat) and "ngày tới" in r["body"]["text"]), 15))

# ---------- Messenger through the shop's own Page ----------
mock("/control/reset", {})
link = call("POST", "/v1/me/notify/link", {"channel": "messenger", "page_id": page}, token=t1, expect=200)[1]
check("shop Page link prefills the code", link["url"].startswith(f"https://m.me/{page}?ref=HC-") and "&text=HC-" in link["url"], link["url"])
sub = log(lambda r: r["path"].endswith(f"/{page}/subscribed_apps"))
check("shop Page subscribed to postbacks and referrals", sub and "messaging_referrals" in sub[0]["query"]["subscribed_fields"][0] and sub[0]["query"]["access_token"][0] == f"shop-page-token-{sfx}", sub)
status, *_ = call("POST", "/v1/me/notify/link", {"channel": "messenger", "page_id": "123456789"}, token=t1)
check("another shop's Page is refused", status == 400)
psid = "staff-" + sfx
webhook(page, {"sender": {"id": psid}, "recipient": {"id": page}, "timestamp": int(time.time() * 1000), "message": {"mid": "m-" + uuid.uuid4().hex, "text": link["code"]}})
got = wait_for(lambda: [t for t in targets(t1) if t["channel"] == "messenger"], 20)
check("typed code on the shop Page links the staff member", got and got[0]["page_id"] == page and got[0]["via"] == f"Trang Shop {sfx}", got)
reply = wait_for(lambda: log(lambda r: r["path"].endswith("/me/messages") and r["body"]["recipient"]["id"] == psid), 10)
check("answer goes out through the shop Page's token", reply and reply[0]["query"]["access_token"][0] == f"shop-page-token-{sfx}" and "Đã kết nối" in reply[0]["body"]["message"]["text"], reply)
check("the code never reached the shop's AI", sql(f"SELECT count(*) FROM conversations WHERE external_id LIKE '%{psid}%'") == "0")
# Same code again via the m.me referral: friendly, not an error.
mock("/control/reset", {})
webhook(page, {"sender": {"id": psid}, "recipient": {"id": page}, "timestamp": int(time.time() * 1000), "referral": {"ref": link["code"], "source": "SHORTLINK", "type": "OPEN_THREAD"}})
again = wait_for(lambda: log(lambda r: r["path"].endswith("/me/messages") and r["body"]["recipient"]["id"] == psid), 10)
check("second arrival of the same code says 'already connected'", again and "Đã kết nối rồi" in again[0]["body"]["message"]["text"], again)

# ---------- kinds and dedupe: a shoot reminder ----------
my = {t["channel"] + ("-group" if t["group"] else ""): t for t in targets(t1)}
call("PATCH", f"/v1/me/notify/targets/{my['messenger']['id']}", {"kinds": ["publish", "video"]}, token=t1, expect=204)
status, *_ = call("PATCH", f"/v1/me/notify/targets/{my['messenger']['id']}", {"kinds": ["spam"]}, token=t1)
check("unknown kind refused", status == 400)
status, *_ = call("PATCH", f"/v1/me/notify/targets/{my['messenger']['id']}", {"paused": True}, token=t2)
check("someone else's place cannot be changed", status == 404)
mock("/control/reset", {})
shoot = datetime.now(timezone.utc) + timedelta(minutes=30)
item = call("POST", "/v1/content", {"title": "Video nhóm " + sfx, "shoot_at": shoot.isoformat(), "script": {"scenes": [
    {"shot": "talking", "line": "Xin chào cả nhà", "visual": "Cận mặt", "seconds": 4, "tip": ""},
    {"shot": "product", "line": "", "visual": "Cận sản phẩm", "seconds": 3, "tip": ""}]}}, token=t1, expect=201)[1]
to_group = wait_for(lambda: log(lambda r: r["path"].endswith("/sendMessage") and r["body"]["chat_id"] == str(group_chat) and "Sắp đến giờ quay" in r["body"]["text"]), 60)
time.sleep(25)
to_group = log(lambda r: r["path"].endswith("/sendMessage") and r["body"]["chat_id"] == str(group_chat) and "giờ quay" in r["body"]["text"])
check("shared group gets the shoot reminder once (two staff linked it)", len(to_group) == 1, len(to_group))
check("Messenger place without 'Lịch quay' gets no shoot reminder", not log(lambda r: r["path"].endswith("/me/messages") and r["body"]["recipient"]["id"] == psid))
deliv = json.loads(sql(f"SELECT deliveries FROM reminders WHERE item_id = '{item['id']}' AND user_id = (SELECT id FROM users WHERE username = '{u2}') AND kind = 'shoot'") or "[]")
check("the second copy is recorded as shared", any(d.get("shared") for d in deliv), deliv)

# ---------- per-place test, migration, kicked bot ----------
r = call("POST", f"/v1/me/notify/targets/{my['messenger']['id']}/test", token=t1, expect=200)[1]
check("per-place test through the shop Page", r["ok"] and r["channel"] == "messenger", r)
for chat, label in ((-555, "Nhóm cũ"), (-999, "Nhóm bị xoá bot")):
    link = call("POST", "/v1/me/notify/link", {"channel": "telegram", "group": True}, token=t2, expect=200)[1]
    tg({"message": {"message_id": 9, "chat": {"id": chat, "type": "group", "title": label}, "from": {"id": 3}, "text": f"/start {link['code']}"}})
    wait_for(lambda: [t for t in targets(t2) if t["label"] == label], 20)
mine = {t["label"]: t for t in targets(t2)}
r = call("POST", f"/v1/me/notify/targets/{mine['Nhóm cũ']['id']}/test", token=t2, expect=200)[1]
check("group upgraded to supergroup: follows the new id", r["ok"] and sql(f"SELECT address FROM notify_targets WHERE id = '{mine['Nhóm cũ']['id']}'") == "-100555", r)
r = call("POST", f"/v1/me/notify/targets/{mine['Nhóm bị xoá bot']['id']}/test", token=t2, expect=200)[1]
check("bot removed from group: clear reason", not r["ok"] and "xoá khỏi nhóm" in r["error"], r)
check("reason shown on the place", "xoá khỏi nhóm" in (next(t for t in targets(t2) if t["label"] == "Nhóm bị xoá bot")["last_error"] or ""))
tg({"my_chat_member": {"chat": {"id": -100555, "type": "supergroup", "title": "Nhóm cũ"}, "new_chat_member": {"status": "kicked"}}})
check("bot kicked event marks the place", wait_for(lambda: "xoá khỏi nhóm" in (next(t for t in targets(t2) if t["label"] == "Nhóm cũ")["last_error"] or ""), 15))
call("PATCH", f"/v1/me/notify/targets/{mine['Nhóm bị xoá bot']['id']}", {"paused": True}, token=t2, expect=204)
check("paused place is skipped", all(t["paused"] for t in targets(t2) if t["label"] == "Nhóm bị xoá bot"))

# ---------- video: chunked upload, resume, media links ----------
size = 9 * 1024 * 1024 + 12345
data = os.urandom(size)
made = call("POST", f"/v1/content/{item['id']}/clips", {"scene": 0, "filename": "IMG_0001.MOV", "size": size}, token=t1, expect=200)[1]
status, *_ = call("POST", f"/v1/content/{item['id']}/clips", {"scene": 7, "filename": "a.mp4", "size": 10}, token=t1)
check("scene outside the script refused", status == 400)
status, *_ = call("POST", f"/v1/content/{item['id']}/clips", {"scene": 0, "filename": "virus.exe", "size": 10}, token=t1)
check("non-video file refused", status == 400)
status, body, *_ = call("PUT", f"/v1/clips/{made['id']}/data?offset=0", raw=data[:8 * 1024 * 1024], token=t1)
check("first chunk accepted", status == 200 and body["received"] == 8 * 1024 * 1024, body)
status, body, *_ = call("PUT", f"/v1/clips/{made['id']}/data?offset=0", raw=data[:100], token=t1)
check("out-of-order chunk refused with current size (resume point)", status == 409 and body["received"] == 8 * 1024 * 1024, body)
status, *_ = call("PUT", f"/v1/clips/{made['id']}/data?offset={8 * 1024 * 1024}", raw=data[8 * 1024 * 1024:], token=t2)
check("staff of the same shop can continue the upload", status == 200)
other = "x" + sfx
call("POST", "/admin/users", {"shop": "Other " + sfx, "username": other, "password": "matkhau123"}, headers=ADMIN, expect=200)
t3 = login(other)
check("another shop cannot see the clip", call("GET", f"/v1/clips/{made['id']}", token=t3)[0] == 404)
check("another shop cannot see the video page", call("GET", f"/v1/content/{item['id']}/video", token=t3)[0] == 404)
ov = call("GET", f"/v1/content/{item['id']}/video", token=t1, expect=200)[1]
clip = next(c for c in ov["clips"] if c["id"] == made["id"])
check("upload complete and ready", clip["status"] == "ready" and clip["received"] == size, clip)
status, _, hdrs, body = call("GET", clip["url"], headers={"Range": "bytes=100-199"})
check("media link serves byte ranges", status == 206 and body == data[100:200] and {k.lower(): v for k, v in hdrs.items()}.get("content-range") == f"bytes 100-199/{size}", (status, hdrs))
status, _, _, body = call("GET", clip["url"])
check("media link serves the whole file", status == 200 and hashlib.sha256(body).hexdigest() == hashlib.sha256(data).hexdigest())
check("tampered media link refused", call("GET", clip["url"].replace("sig=", "sig=00"))[0] == 401)
check("expired media link refused", call("GET", clip["url"].split("?")[0] + "?exp=1&sig=" + "0" * 64)[0] == 401)
check("usage shows the monthly limit", ov["usage"]["limit"] == 20 and ov["usage"]["used"] == 0, ov["usage"])

# ---------- jobs, quota, cancel ----------
job = call("POST", f"/v1/content/{item['id']}/video/jobs", {"kind": "edit", "music": "upbeat", "captions": True}, token=t1, expect=200)[1]
check("edit job queued with options", json.loads(sql(f"SELECT options FROM video_jobs WHERE id = '{job['id']}'")) == {"music": "upbeat", "captions": True})
status, body, *_ = call("POST", f"/v1/content/{item['id']}/video/jobs", {"kind": "edit"}, token=t1)
check("one job at a time per video", status == 400, body)
status, *_ = call("DELETE", f"/v1/clips/{made['id']}", token=t1)
check("footage cannot be deleted while editing", status == 400)
call("POST", f"/v1/video/jobs/{job['id']}/cancel", token=t1, expect=204)
status, body, *_ = call("POST", f"/v1/content/{item['id']}/video/jobs", {"kind": "revise", "feedback": "bỏ cảnh 2"}, token=t1)
check("AI fix without a finished video refused", status == 400 and "Chưa có bản dựng" in body.get("error", ""), body)
check("cancel works", sql(f"SELECT status FROM video_jobs WHERE id = '{job['id']}'") == "cancelled")
check("cancelled jobs are not counted", call("GET", f"/v1/content/{item['id']}/video", token=t1)[1]["usage"]["used"] == 0)
call("PUT", "/admin/settings", {"video_monthly_limit": "1"}, headers=ADMIN, expect=200)
job = call("POST", f"/v1/content/{item['id']}/video/jobs", {"kind": "edit"}, token=t1, expect=200)[1]
# Simulate the worker finishing it.
render_id = str(uuid.uuid4())
sql(f"""INSERT INTO video_renders (id, tenant_id, item_id, job_id, edl, duration_s, size_bytes, checks, review)
        VALUES ('{render_id}', '{tenant}', '{item['id']}', '{job['id']}', '{{"segments":[{{"scene":0}}]}}', 41.5, 1000, '{{"1080x1920": true}}', '{{"notes": "Đã chọn take 2 cho cảnh 1."}}')""")
sql(f"UPDATE video_jobs SET status = 'done', stage = 'final', progress = 100, finished_at = now(), metrics = '{{\"claude_usd_total\": 0.33}}' WHERE id = '{job['id']}'")
status, body, *_ = call("POST", f"/v1/content/{item['id']}/video/jobs", {"kind": "edit"}, token=t1)
check("monthly AI edit limit enforced", status == 403 and "hết 1 lượt" in body.get("error", ""), body)
check("hand edits (render) do not use the AI quota", call("POST", f"/v1/content/{item['id']}/video/jobs", {"kind": "render", "edl": {"segments": [{"scene": 0}]}}, token=t1)[0] == 200)
call("PUT", "/admin/settings", {"video_monthly_limit": None}, headers=ADMIN, expect=200)
notice = wait_for(lambda: sql(f"SELECT title FROM notifications WHERE item_id = '{item['id']}' AND title LIKE '%Đã dựng xong%' AND user_id = (SELECT id FROM users WHERE username = '{u1}')"), 30)
check("in-app 'video ready' notice for the person who asked", notice and "Video nhóm" in notice, notice)
vid = wait_for(lambda: log(lambda r: r["path"].endswith("/sendMessage") and "Đã dựng xong" in r["body"]["text"]), 15)
check("'video ready' on Telegram with a link to the video page", vid and "#video/" in json.dumps(vid[0]["body"]), vid[:1])
vm = log(lambda r: r["path"].endswith("/me/messages") and "Đã dựng xong" in json.dumps(r["body"], ensure_ascii=False))
check("'video ready' through the shop Page (kind 'video' chosen)", vm and vm[0]["query"]["access_token"][0] == f"shop-page-token-{sfx}", vm[:1])
check("u2 did not get u1's 'video ready'", not sql(f"SELECT 1 FROM notifications WHERE item_id = '{item['id']}' AND title LIKE '%Đã dựng xong%' AND user_id = (SELECT id FROM users WHERE username = '{u2}')"))

# ---------- deleting the item removes its media ----------
media = f"/media/{tenant}/{item['id']}"
exists = lambda: subprocess.run(["docker", "exec", "halocom-test-app-1", "test", "-d", media]).returncode == 0
check("footage is stored on the media volume", exists())
sql(f"UPDATE video_jobs SET status = 'cancelled' WHERE item_id = '{item['id']}' AND status IN ('queued', 'running')")
call("DELETE", f"/v1/content/{item['id']}", token=t1, expect=204)
check("deleting the video removes its files", wait_for(lambda: not exists(), 10))

passed = sum(ok for _, ok in results)
print(f"\n{passed}/{len(results)} checks passed")
sys.exit(0 if passed == len(results) else 1)
