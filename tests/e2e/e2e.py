"""End-to-end test of the content calendar and reminders against the isolated test stack.

Usage: python e2e.py <path to .env> [--no-ai]
"""
import hashlib
import hmac
import json
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timedelta, timezone

BASE = "http://localhost:8799"
MOCK = "http://localhost:9009"
ENV = dict(
    line.split("=", 1) for line in open(sys.argv[1], encoding="utf-8").read().splitlines()
    if "=" in line and not line.startswith("#")
)
NO_AI = "--no-ai" in sys.argv
VN = timezone(timedelta(hours=7))
results = []


def call(method, path, body=None, token=None, headers=None, raw=None, expect=None):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    req = urllib.request.Request(BASE + path, data=data, method=method)
    req.add_header("content-type", "application/json")
    if token:
        req.add_header("authorization", "Bearer " + token)
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=300) as resp:
            status, text = resp.status, resp.read().decode()
    except urllib.error.HTTPError as e:
        status, text = e.code, e.read().decode()
    payload = json.loads(text) if text and text[0] in "[{" else text
    if expect is not None and status != expect:
        raise AssertionError(f"{method} {path} -> {status} {payload}")
    return status, payload


def mock(path, body=None):
    req = urllib.request.Request(MOCK + path, data=json.dumps(body).encode() if body is not None else None, method="POST" if body is not None else "GET")
    req.add_header("content-type", "application/json")
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.loads(resp.read())


def sql(query):
    out = subprocess.run(["docker", "exec", "halocom-test-db-1", "psql", "-U", "pancake", "-At", "-c", query], capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(out.stderr)
    return out.stdout.strip()


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))


def wait_for(pred, seconds=90, step=2):
    end = time.time() + seconds
    while time.time() < end:
        value = pred()
        if value:
            return value
        time.sleep(step)
    return None


def sent(kind_filter):
    return [r for r in mock("/control/log") if kind_filter(r)]


def webhook(entry_id, event):
    payload = json.dumps({"object": "page", "entry": [{"id": entry_id, "time": int(time.time() * 1000), "messaging": [event]}]}).encode()
    sig = hmac.new(ENV["FB_APP_SECRET"].encode(), payload, hashlib.sha256).hexdigest()
    return call("POST", "/webhooks/messenger", raw=payload, headers={"x-hub-signature-256": "sha256=" + sig})


def iso(dt):
    return dt.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")


# ---------- setup ----------
admin = {"x-admin-token": ENV["ADMIN_TOKEN"]}
suffix = uuid.uuid4().hex[:6]
user, other = f"shop{suffix}", f"other{suffix}"
call("POST", "/admin/users", {"shop": "Son Môi Hạnh " + suffix, "username": user, "password": "matkhau123"}, headers=admin, expect=200)
call("POST", "/admin/users", {"shop": "Shop khác " + suffix, "username": other, "password": "matkhau123"}, headers=admin, expect=200)
_, s = call("POST", "/auth/login", {"username": user, "password": "matkhau123"}, expect=200)
tok = s["token"]
_, s2 = call("POST", "/auth/login", {"username": other, "password": "matkhau123"}, expect=200)
tok2 = s2["token"]
_, nb = call("POST", "/v1/notebooks", {"name": "Tư vấn son"}, token=tok, expect=200)
knowledge = (
    "Shop Son Môi Hạnh bán son thỏi handmade tại Đà Nẵng.\n"
    "Sản phẩm mới: Son lì Mộc Lan, 6 màu (đỏ gạch, cam đất, hồng đất, đỏ rượu, nude, cam cháy), giá 189.000đ/thỏi.\n"
    "Thành phần: sáp ong, dầu dừa, bơ hạt mỡ, màu khoáng. Không chì. Bám màu 5-6 tiếng, ăn uống nhẹ vẫn giữ màu.\n"
    "Combo 2 thỏi 350.000đ. Freeship đơn từ 300.000đ. Đổi màu trong 7 ngày nếu chưa dùng.\n"
    "Kênh: Facebook Page Son Môi Hạnh, TikTok @sonmoihanh."
)
call("POST", f"/v1/notebooks/{nb['id']}/sources/text", {"title": "Sản phẩm và chính sách", "text": knowledge}, token=tok)
ready = wait_for(lambda: all(x["status"] != "processing" for x in call("GET", f"/v1/notebooks/{nb['id']}/sources", token=tok)[1]), 60)
check("knowledge source processed", ready)

# ---------- planner (real Claude calls) ----------
items = []
if not NO_AI:
    t0 = time.time()
    status, out = call("POST", "/v1/content/planner", {"message": "Tuần sau làm giúp mình 3 video giới thiệu son Mộc Lan, đăng TikTok và Facebook. Gom quay trong một buổi.", "notebook_id": nb["id"]}, token=tok)
    planner_secs = time.time() - t0
    check("planner turn succeeds", status == 200, str(out)[:300])
    print(f"   planner took {planner_secs:.1f}s; reply: {out.get('reply', '')[:400]}")
    created = [c for c in out.get("changes", []) if c["type"] == "created"]
    check("planner created 3 videos", len(created) == 3, json.dumps(out.get("changes"), ensure_ascii=False)[:400])
    _, items = call("GET", "/v1/content", token=tok)
    now = datetime.now(timezone.utc)
    future = all(datetime.fromisoformat(i["publish_at"].replace("Z", "+00:00")) > now for i in items if i["publish_at"])
    check("all posting times in the future", future)
    order_ok = all(i["shoot_at"] and i["publish_at"] and i["shoot_at"] <= i["publish_at"] for i in items)
    check("each video is shot before it is posted", order_ok)
    shoots = {i["shoot_at"] for i in items}
    check("videos grouped into one shoot session", len(shoots) == 1, f"{len(shoots)} shoot times")
    scripts_ok = all(len(i["script"].get("scenes", [])) >= 4 and i["script"].get("hook") and i["script"].get("caption") for i in items)
    check("scripts have hook, caption and 4+ scenes", scripts_ok)
    import re
    amounts = set()
    for i in items:
        text = json.dumps(i["script"], ensure_ascii=False).lower()
        for m in re.finditer(r"(\d{2,3})(?:[.,]000)?\s*(?:nghìn|ngàn|k(?![a-zà-ỹ])|đ|000)", text):
            amounts.add(int(m.group(1)))
    known = {189, 350, 300}
    check("every price in the scripts comes from the knowledge (189k, combo 350k, freeship 300k)", amounts <= known, str(sorted(amounts)))
    print(f"   prices mentioned in scripts: {sorted(amounts)}")
    hours = [datetime.fromisoformat(i["publish_at"].replace("Z", "+00:00")).astimezone(VN).hour for i in items]
    check("posting times are in sensible hours (7-22h)", all(7 <= h <= 22 for h in hours), str(hours))
    platforms_ok = all(set(i["platforms"]) >= {"tiktok", "facebook"} for i in items)
    check("platforms follow the request", platforms_ok)
    for i in items:
        local = lambda v: datetime.fromisoformat(v.replace("Z", "+00:00")).astimezone(VN).strftime("%a %d/%m %H:%M") if v else "-"
        print(f"   - {i['title']} | quay {local(i['shoot_at'])} | đăng {local(i['publish_at'])} | {len(i['script'].get('scenes', []))} cảnh | hook: {i['script'].get('hook', '')[:80]}")

    # Rewrite one script.
    target = items[0]
    t0 = time.time()
    status, out = call("POST", f"/v1/content/{target['id']}/rewrite", {"instruction": "Rút ngắn còn khoảng 30 giây, hook gây tò mò hơn"}, token=tok)
    check("rewrite succeeds", status == 200 and out.get("item"), str(out)[:300])
    if status == 200:
        new = out["item"]
        check("rewrite keeps the times", new["shoot_at"] == target["shoot_at"] and new["publish_at"] == target["publish_at"])
        dur = new["script"].get("duration_seconds") or 0
        check("rewrite shortened the video (<= 40s)", 0 < dur <= 40, f"{dur}s")
        print(f"   rewrite took {time.time() - t0:.1f}s; new hook: {new['script'].get('hook', '')[:100]}")

    # Follow-up turn that moves something.
    status, out = call("POST", "/v1/content/planner", {"message": "Dời video thứ hai sang đăng lúc 20:00 cùng ngày nhé", "notebook_id": nb["id"]}, token=tok)
    upd = [c for c in out.get("changes", []) if c["type"] == "updated"] if status == 200 else []
    check("planner follow-up updates instead of duplicating", status == 200 and len(upd) >= 1 and not any(c["type"] == "created" for c in out.get("changes", [])), json.dumps(out, ensure_ascii=False)[:300])
    _, items = call("GET", "/v1/content", token=tok)
    check("still 3 videos after the follow-up", len(items) == 3, str(len(items)))
    _, usage = call("GET", "/v1/content/usage", token=tok)
    print(f"   AI usage this month: {json.dumps(usage['features'], ensure_ascii=False)} total ${usage['total_usd']}")

# ---------- linking channels ----------
mock("/control/reset", {})
_, link = call("POST", "/v1/me/notify/link", {"channel": "telegram"}, token=tok, expect=200)
check("telegram link points at the bot", link["url"].startswith("https://t.me/halocom_test_bot?start="), link["url"])
code = link["url"].split("start=")[1]
mock("/control/tg_update", {"message": {"message_id": 1, "chat": {"id": 555001, "type": "private"}, "from": {"id": 555001, "first_name": "Hạnh", "username": "hanh_shop"}, "text": f"/start {code}"}})
linked = wait_for(lambda: [t for t in call("GET", "/v1/me/notify", token=tok)[1]["targets"] if t["channel"] == "telegram"], 20, 1)
check("telegram /start links the account", linked)
check("telegram confirmation sent", wait_for(lambda: sent(lambda r: r["path"].endswith("/sendMessage") and "Đã kết nối" in json.dumps(r["body"], ensure_ascii=False)), 10, 1))

_, link = call("POST", "/v1/me/notify/link", {"channel": "messenger"}, token=tok, expect=200)
check("messenger link is an m.me ref link", link["url"].startswith("https://m.me/999000?ref="), link["url"])
mcode = link["url"].split("ref=")[1]
status, _ = webhook("999000", {"sender": {"id": "PSID777"}, "recipient": {"id": "999000"}, "timestamp": int(time.time() * 1000), "postback": {"title": "Bắt đầu", "payload": "HC|start", "referral": {"ref": mcode, "source": "SHORTLINK", "type": "OPEN_THREAD"}}})
check("signed webhook accepted", status == 200)
linked = wait_for(lambda: [t for t in call("GET", "/v1/me/notify", token=tok)[1]["targets"] if t["channel"] == "messenger"], 20, 1)
check("messenger ref link connects the account", linked)
check("messenger target labelled with profile name", linked and linked[0]["label"] == "Chủ Shop Test")
status, _ = webhook("999000", {"sender": {"id": "PSID777"}, "recipient": {"id": "999000"}, "timestamp": 1, "message": {"mid": "x1" + suffix, "text": "hello"}})
bad_sig = call("POST", "/webhooks/messenger", raw=b'{"entry":[]}', headers={"x-hub-signature-256": "sha256=00"})[0]
check("unsigned webhook rejected", bad_sig == 401)

status, out = call("POST", "/v1/me/notify/email", {"email": "hanh@example.com"}, token=tok)
check("email code sent", status == 200, str(out))
mail = wait_for(lambda: sent(lambda r: r["path"] == "/resend/emails"), 10, 1)
email_code = None
if mail:
    import re
    email_code = re.search(r"\b(\d{6})\b", mail[-1]["body"]["text"]).group(1)
st, _ = call("POST", "/v1/me/notify/email/verify", {"code": "000000" if email_code != "000000" else "111111"}, token=tok)
check("wrong email code rejected", st == 400)
st, _ = call("POST", "/v1/me/notify/email/verify", {"code": email_code}, token=tok)
check("email verified", st == 204)
_, notify = call("GET", "/v1/me/notify", token=tok)
check("three channels linked", sorted(t["channel"] for t in notify["targets"]) == ["email", "messenger", "telegram"], str(notify["targets"]))
check("email masked in settings", any(t["label"] == "h***@example.com" for t in notify["targets"]))

# ---------- reminders ----------
call("PATCH", "/v1/me/notify", {"remind_lead_minutes": 1}, token=tok, expect=204)
mock("/control/reset", {})
shoot = datetime.now(timezone.utc) + timedelta(seconds=100)
_, a = call("POST", "/v1/content", {"title": "Test quay A", "platforms": ["tiktok"], "shoot_at": iso(shoot), "publish_at": iso(shoot + timedelta(days=1)),
                                     "script": {"hook": "Hook A", "scenes": [{"shot": "talking", "line": "Xin chào", "visual": "mặt", "seconds": 3, "tip": "quay dọc"}], "shooting_notes": "Mang son"}}, token=tok, expect=201)
_, b = call("POST", "/v1/content", {"title": "Test quay B", "platforms": ["facebook"], "shoot_at": iso(shoot), "publish_at": iso(shoot + timedelta(days=2))}, token=tok, expect=201)
pending = sql(f"SELECT count(*) FROM reminders WHERE item_id IN ('{a['id']}','{b['id']}') AND status='pending'")
check("reminders planned for both videos (shoot+post each)", pending == "4", pending)
# Editing without changing the time must not add reminders.
call("PATCH", f"/v1/content/{a['id']}", {"notes": "ghi chú"}, token=tok, expect=200)
check("editing notes keeps reminders as they were", sql(f"SELECT count(*) FROM reminders WHERE item_id = '{a['id']}'") == "2")

print("   waiting for the shoot reminder (about 1 minute)…")
tg = wait_for(lambda: sent(lambda r: r["path"].endswith("/sendMessage") and "Buổi quay" in json.dumps(r["body"], ensure_ascii=False)), 150, 3)
check("grouped shoot reminder sent on Telegram", tg)
fb = sent(lambda r: r["path"].endswith("/me/messages") and "Buổi quay" in json.dumps(r["body"], ensure_ascii=False))
check("grouped shoot reminder sent on Messenger", fb)
if fb:
    qr = fb[-1]["body"]["message"].get("quick_replies", [])
    check("messenger reminder has a quick reply (keeps the 24h window open)", len(qr) >= 1, str(qr))
    check("messenger reminder sent as UPDATE", fb[-1]["body"]["messaging_type"] == "UPDATE")
em = sent(lambda r: r["path"] == "/resend/emails" and "Buổi quay" in r["body"]["subject"])
check("grouped shoot reminder sent by email", em)
only_one = sent(lambda r: r["path"].endswith("/sendMessage") and "Test quay" in json.dumps(r["body"], ensure_ascii=False))
check("both videos in a single Telegram message", len(only_one) == 1, str(len(only_one)))
_, notes = call("GET", "/v1/notifications", token=tok)
check("in-app notification created", any("Buổi quay" in n["title"] for n in notes["items"]))
dl = json.loads(sql(f"SELECT deliveries FROM reminders WHERE item_id = '{a['id']}' AND kind='shoot'") or "[]")
check("deliveries recorded per channel", sorted(d["channel"] for d in dl) == ["app", "email", "messenger", "telegram"] and all(d["ok"] for d in dl), str(dl))

# Snooze the batch from Telegram.
batch = sql(f"SELECT batch_id FROM reminders WHERE item_id = '{a['id']}' AND kind='shoot'")
mock("/control/tg_update", {"callback_query": {"id": "cb1", "data": f"HC|s|{batch}", "from": {"id": 555001}, "message": {"message_id": 9, "chat": {"id": 555001, "type": "private"}}}})
snoozed = wait_for(lambda: sql(f"SELECT count(*) FROM reminders WHERE batch_id IS NULL AND snoozed AND item_id IN ('{a['id']}','{b['id']}')") == "2", 15, 1)
check("snooze from Telegram schedules both again in an hour", snoozed)

# Single-video reminder with buttons, then "done" from Messenger.
mock("/control/reset", {})
single = datetime.now(timezone.utc) + timedelta(seconds=90)
_, c = call("POST", "/v1/content", {"title": "Test đăng C", "platforms": ["tiktok", "facebook"], "publish_at": iso(single),
                                     "script": {"caption": "Son mới về nè 💄", "hashtags": ["son", "#review"], "scenes": []}}, token=tok, expect=201)
fb = wait_for(lambda: sent(lambda r: r["path"].endswith("/me/messages") and "Test đăng C" in json.dumps(r["body"], ensure_ascii=False)), 150, 3)
check("single publish reminder on Messenger", fb)
if fb:
    msg = fb[-1]["body"]["message"]
    check("publish reminder carries caption and hashtags", "Son mới về nè" in msg["text"] and "#son #review" in msg["text"], msg["text"][:200])
    payloads = [q["payload"] for q in msg.get("quick_replies", [])]
    check("single reminder offers done / snooze / tomorrow", len(payloads) == 3, str(payloads))
    done = next(p for p in payloads if p.startswith("HC|d|"))
    webhook("999000", {"sender": {"id": "PSID777"}, "recipient": {"id": "999000"}, "timestamp": int(time.time() * 1000), "message": {"mid": "q1" + suffix, "text": "✅ Đã đăng", "quick_reply": {"payload": done}}})
    posted = wait_for(lambda: call("GET", f"/v1/content/{c['id']}", token=tok)[1]["status"] == "posted", 15, 1)
    check("quick reply 'done' marks the video posted", posted)

# Tomorrow button moves the post a day.
_, d = call("POST", "/v1/content", {"title": "Test dời D", "publish_at": iso(datetime.now(timezone.utc) + timedelta(seconds=70))}, token=tok, expect=201)
rid = wait_for(lambda: sql(f"SELECT id FROM reminders WHERE item_id = '{d['id']}' AND status = 'sent'"), 150, 3)
before = call("GET", f"/v1/content/{d['id']}", token=tok)[1]["publish_at"]
mock("/control/tg_update", {"callback_query": {"id": "cb2", "data": f"HC|t|{rid}", "from": {"id": 555001}, "message": {"message_id": 10, "chat": {"id": 555001, "type": "private"}}}})
moved = wait_for(lambda: call("GET", f"/v1/content/{d['id']}", token=tok)[1]["publish_at"] != before, 15, 1)
check("'tomorrow' button moves the post by a day", moved)
after = call("GET", f"/v1/content/{d['id']}", token=tok)[1]["publish_at"]
if moved:
    delta = datetime.fromisoformat(after.replace("Z", "+00:00")) - datetime.fromisoformat(before.replace("Z", "+00:00"))
    check("moved exactly 24h", delta == timedelta(days=1), str(delta))
check("a new reminder is planned for the moved post", sql(f"SELECT count(*) FROM reminders WHERE item_id = '{d['id']}' AND status = 'pending'") == "1")

# Messenger window closed: Messenger is skipped with a clear reason, others still work.
sql("UPDATE notify_targets SET last_inbound_at = now() - interval '25 hours' WHERE channel = 'messenger'")
_, t = call("POST", "/v1/me/notify/test", {}, token=tok, expect=200)
m = next(x for x in t["deliveries"] if x["channel"] == "messenger")
check("outside 24h: messenger not attempted, reason given", not m["ok"] and "24 giờ" in (m["error"] or ""), str(m))
check("outside 24h: telegram and email still delivered", all(x["ok"] for x in t["deliveries"] if x["channel"] in ("telegram", "email", "app")))

# Renewal prompt: messenger only, window closing, reminders ahead.
mock("/control/reset", {})
sql("DELETE FROM notify_targets WHERE channel <> 'messenger'")
sql("UPDATE notify_targets SET last_inbound_at = now() - interval '21 hours', renew_asked_at = NULL WHERE channel = 'messenger'")
call("POST", "/v1/content", {"title": "Test xa E", "publish_at": iso(datetime.now(timezone.utc) + timedelta(days=3))}, token=tok, expect=201)
hour = datetime.now(VN).hour
if 8 <= hour < 22:
    prompt = wait_for(lambda: sent(lambda r: r["path"].endswith("/me/messages") and "Tiếp tục nhắc" in json.dumps(r["body"], ensure_ascii=False)), 60, 3)
    check("renewal prompt sent before the Messenger window closes", prompt)
    time.sleep(25)
    again = sent(lambda r: r["path"].endswith("/me/messages") and "Tiếp tục nhắc" in json.dumps(r["body"], ensure_ascii=False))
    check("renewal prompt sent only once per window", len(again) == 1, str(len(again)))
else:
    print("   (renewal prompt skipped: outside 08-22h Vietnam time)")

# Daily digest at the chosen hour.
mock("/control/reset", {})
sql("UPDATE notify_targets SET last_inbound_at = now() WHERE channel = 'messenger'")
today_event = datetime.now(VN).replace(hour=23, minute=0, second=0, microsecond=0)
if today_event > datetime.now(VN):
    call("POST", "/v1/content", {"title": "Test hôm nay F", "publish_at": iso(today_event)}, token=tok, expect=201)
    call("PATCH", "/v1/me/notify", {"digest_hour": hour, "daily_digest": True}, token=tok, expect=204)
    sql(f"UPDATE users SET digest_sent_on = NULL WHERE username = '{user}'")
    digest = wait_for(lambda: sent(lambda r: r["path"].endswith("/me/messages") and "Lịch hôm nay" in json.dumps(r["body"], ensure_ascii=False)), 60, 3)
    check("daily digest sent at the chosen hour", digest)
    time.sleep(25)
    count = len(sent(lambda r: r["path"].endswith("/me/messages") and "Lịch hôm nay" in json.dumps(r["body"], ensure_ascii=False)))
    check("daily digest sent once", count == 1, str(count))

# Agenda command and unknown senders on the notification Page.
mock("/control/reset", {})
webhook("999000", {"sender": {"id": "PSID777"}, "recipient": {"id": "999000"}, "timestamp": int(time.time() * 1000), "message": {"mid": "q9" + suffix, "text": "lịch"}})
agenda = wait_for(lambda: sent(lambda r: r["path"].endswith("/me/messages") and "Lịch 7 ngày tới" in json.dumps(r["body"], ensure_ascii=False)), 15, 1)
check("'lịch' on Messenger answers with the agenda", agenda)
webhook("999000", {"sender": {"id": "STRANGER"}, "recipient": {"id": "999000"}, "timestamp": int(time.time() * 1000), "message": {"mid": "q10" + suffix, "text": "alo"}})
stranger = wait_for(lambda: sent(lambda r: r["path"].endswith("/me/messages") and r["body"]["recipient"]["id"] == "STRANGER"), 15, 1)
check("unknown sender gets connection instructions", stranger and "Thêm nơi nhận" in stranger[-1]["body"]["message"]["text"])
check("notification Page messages never reach the shop AI", sql("SELECT count(*) FROM conversations WHERE external_id LIKE 'messenger:PSID777%' OR external_id LIKE 'messenger:STRANGER%'") == "0")

# ---------- isolation and validation ----------
st, _ = call("GET", f"/v1/content/{a['id']}", token=tok2)
check("another shop cannot read this shop's video", st == 404)
st, _ = call("PATCH", f"/v1/content/{a['id']}", {"title": "hack"}, token=tok2)
check("another shop cannot edit it", st == 404)
st, _ = call("DELETE", f"/v1/content/{a['id']}", token=tok2)
check("another shop cannot delete it", st == 404)
_, other_list = call("GET", "/v1/content", token=tok2)
check("another shop's calendar is empty", other_list == [])
st, _ = call("POST", "/v1/content", {"title": "x", "platforms": ["myspace"]}, token=tok)
check("unknown platform rejected", st == 400)
st, _ = call("POST", "/v1/content", {"title": "x", "publish_at": "2020-01-01T00:00:00Z"}, token=tok)
check("time in the past rejected", st == 400)
st, _ = call("POST", "/v1/content", {"title": "   "}, token=tok)
check("empty title rejected", st == 400)
st, _ = call("GET", "/v1/content")
check("calendar requires sign-in", st == 401)

failed = [r for r in results if not r[1]]
print(f"\n{len(results) - len(failed)}/{len(results)} checks passed")
sys.exit(1 if failed else 0)
