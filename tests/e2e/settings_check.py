"""Security and behaviour checks for /admin/settings on the test stack (port 8799).
Reads ADMIN_TOKEN and ANTHROPIC_API_KEY from the project .env without printing them."""
import json
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid

BASE = "http://localhost:8799"
env = {}
for line in open(sys.argv[1] if len(sys.argv) > 1 else "../../.env", encoding="utf-8"):
    if "=" in line and not line.lstrip().startswith("#"):
        k, v = line.rstrip("\n").split("=", 1)
        env[k.strip()] = v.strip()
ADMIN, CLAUDE_KEY = env["ADMIN_TOKEN"], env.get("ANTHROPIC_API_KEY", "")
ok, bad = [], []


def call(method, path, body=None, token=None, admin=False):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = "Bearer " + token
    if admin:
        headers["x-admin-token"] = ADMIN
    req = urllib.request.Request(BASE + path, data=json.dumps(body).encode() if body is not None else None, method=method, headers=headers)
    try:
        resp = urllib.request.urlopen(req, timeout=60)
        raw = resp.read()
        return resp.status, json.loads(raw) if raw else None, raw.decode()
    except urllib.error.HTTPError as e:
        raw = e.read()
        try:
            return e.code, json.loads(raw), raw.decode()
        except ValueError:
            return e.code, None, raw.decode()


def expect(cond, label):
    (ok if cond else bad).append(label)


def sql(q):
    return subprocess.run(["docker", "exec", "halocom-test-db-1", "psql", "-U", "pancake", "-d", "pancake", "-tAc", q], capture_output=True, text=True, encoding="utf-8", errors="replace").stdout.strip()


suffix = uuid.uuid4().hex[:6]
user, admin_user = "shop" + suffix, "boss" + suffix
call("POST", "/admin/users", {"shop": "Shop " + suffix, "username": user, "password": "matkhau123"}, admin=True)
call("POST", "/admin/users", {"shop": "Admin " + suffix, "username": admin_user, "password": "matkhau123"}, admin=True)
sql(f"UPDATE users SET is_admin = true WHERE username = '{admin_user}'")
shop_token = call("POST", "/auth/login", {"username": user, "password": "matkhau123"})[1]["token"]
admin_token = call("POST", "/auth/login", {"username": admin_user, "password": "matkhau123"})[1]["token"]

# Who can see or change settings.
expect(call("GET", "/admin/settings")[0] == 401, "no sign-in: GET /admin/settings -> 401")
expect(call("GET", "/admin/settings", token="st_bogus")[0] == 401, "fake session -> 401")
expect(call("GET", "/admin/settings", token=shop_token)[0] == 403, "shop user: GET -> 403")
expect(call("PUT", "/admin/settings", {"telegram_bot_token": "1:x"}, token=shop_token)[0] == 403, "shop user: PUT -> 403")
expect(call("POST", "/admin/settings/check", {"channel": "claude"}, token=shop_token)[0] == 403, "shop user: check -> 403")
expect(call("PUT", "/admin/settings", {"telegram_bot_token": "1:x"})[0] == 401, "no sign-in: PUT -> 401")
headers_wrong = urllib.request.Request(BASE + "/admin/settings", headers={"x-admin-token": "wrong"})
try:
    urllib.request.urlopen(headers_wrong)
    expect(False, "wrong x-admin-token -> 401")
except urllib.error.HTTPError as e:
    expect(e.code == 401, "wrong x-admin-token -> 401")

# Admin sees settings but never a full secret.
status, data, raw = call("GET", "/admin/settings", token=admin_token)
expect(status == 200, "admin session: GET -> 200")
expect(CLAUDE_KEY and CLAUDE_KEY not in raw and "test-page-token" not in raw and "123:TEST" not in raw and "re_test" not in raw,
       "GET never contains a full secret")
expect(data["values"]["anthropic_api_key"].get("hint", "").startswith("…") and "value" not in data["values"]["anthropic_api_key"], "secret shows only a hint")
expect(data["values"]["llm_model"]["value"] and data["values"]["llm_model"]["source"] == "env", "plain values shown with their source")

# Validation.
expect(call("PUT", "/admin/settings", {"llm_model": "gpt-5"}, token=admin_token)[0] == 400, "bad model rejected")
expect(call("PUT", "/admin/settings", {"nonsense": "x"}, token=admin_token)[0] == 400, "unknown key rejected")
expect(call("PUT", "/admin/settings", {"anthropic_api_key": "hello"}, token=admin_token)[0] == 400, "malformed Claude key rejected")

# Checks against services (Claude is real; the rest is the mock).
r = call("POST", "/admin/settings/check", {"channel": "claude"}, token=admin_token)[1]
expect(r["ok"], f"Claude check: {r['detail']}")
for ch in ["messenger", "telegram", "email"]:
    r = call("POST", "/admin/settings/check", {"channel": ch}, token=admin_token)[1]
    expect(r["ok"], f"{ch} check: {r['detail']}")

# Changes apply at once, and null goes back to .env.
expect(call("PUT", "/admin/settings", {"telegram_bot_token": ""}, token=admin_token)[0] == 200, "turn Telegram off")
s = call("GET", "/v1/me/notify", token=shop_token)[1]
expect(s["channels"]["telegram"] is False, "user sees Telegram off immediately")
expect(call("POST", "/v1/me/notify/link", {"channel": "telegram"}, token=shop_token)[0] == 400, "linking Telegram refused while off")
call("PUT", "/admin/settings", {"telegram_bot_token": None}, token=admin_token)
s = call("GET", "/v1/me/notify", token=shop_token)[1]
expect(s["channels"]["telegram"] is True, "null restores the .env value")
expect(call("POST", "/v1/me/notify/link", {"channel": "telegram"}, token=shop_token)[0] == 200, "linking Telegram works again")

expect(call("PUT", "/admin/settings", {"llm_model": "claude-haiku-5-5", "content_ai_monthly_limit": "5"}, token=admin_token)[0] == 200, "save model + limit")
usage = call("GET", "/v1/content/usage", token=shop_token)[1]
expect(usage.get("monthly_limit") == 5, f"planner limit applied live ({usage.get('monthly_limit')})")
r = call("POST", "/admin/settings/check", {"channel": "claude"}, token=admin_token)[1]
expect(r["ok"] and "claude-haiku-5-5" in r["detail"], f"Claude check uses new model: {r['detail']}")
call("PUT", "/admin/settings", {"llm_model": None, "content_ai_monthly_limit": None}, token=admin_token)

# A bad Claude key is caught by the check and the error does not echo it.
call("PUT", "/admin/settings", {"anthropic_api_key": "sk-ant-wrong-key-123456"}, token=admin_token)
status, r, raw = call("POST", "/admin/settings/check", {"channel": "claude"}, token=admin_token)
expect(not r["ok"] and "wrong-key" not in raw, f"bad Claude key reported: {r['detail']}")
call("PUT", "/admin/settings", {"anthropic_api_key": None}, token=admin_token)
r = call("POST", "/admin/settings/check", {"channel": "claude"}, token=admin_token)[1]
expect(r["ok"], "restored Claude key works")

# Page change subscribes the app and sets up the profile.
urllib.request.urlopen(urllib.request.Request("http://localhost:9009/control/reset", method="POST", data=b"{}"))
r = call("PUT", "/admin/settings", {"notify_page_token": "another-page-token-xyz"}, token=admin_token)[1]
expect(r["messenger"] and r["messenger"]["ok"], f"page change auto-connects: {r['messenger']}")
log = json.loads(urllib.request.urlopen("http://localhost:9009/control/log").read())
expect(any(e["path"].endswith("/999000/subscribed_apps") for e in log), "subscribed_apps called")
call("PUT", "/admin/settings", {"notify_page_token": None}, token=admin_token)

logs = subprocess.run(["docker", "logs", "--since", "5m", "halocom-test-app-1"], capture_output=True, text=True, encoding="utf-8", errors="replace")
alllogs = logs.stdout + logs.stderr
expect("another-page-token-xyz" not in alllogs and "sk-ant-wrong-key" not in alllogs and (not CLAUDE_KEY or CLAUDE_KEY not in alllogs), "no secret in server logs")
expect("" == sql("SELECT 1 FROM platform_settings LIMIT 1"), "all overrides reverted")

for line in ok:
    print("PASS", line)
for line in bad:
    print("FAIL", line)
print(f"{len(ok)}/{len(ok) + len(bad)}")
sys.exit(1 if bad else 0)
