"""Create a shop from a JSON file (default demo/shop.json) together with a sign-in account.

    ADMIN_TOKEN=... python scripts/seed_demo.py [username] [password] [shop.json]

The file holds "shop", "notebook", "instructions", "sources" and optionally "persona"
(sales, care, advisor or lead) and "public_link" (true to switch the public chat link on).

BASE_URL defaults to http://localhost:8787. PACE (seconds between sources, default 21)
keeps ingestion under a 3-requests-per-minute embedding limit; set PACE=0 on a paid plan.
Without a password argument a random one is generated and printed.
"""
import json
import os
import pathlib
import secrets
import sys
import time
import urllib.error
import urllib.request

BASE = os.environ.get("BASE_URL", "http://localhost:8787").rstrip("/")
PACE = float(os.environ.get("PACE", "21"))


def call(method, path, body=None, **headers):
    data = json.dumps(body).encode() if body is not None else None
    if data:
        headers["content-type"] = "application/json"
    request = urllib.request.Request(BASE + path, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            return json.loads(response.read() or b"null")
    except urllib.error.HTTPError as error:
        sys.exit(f"{method} {path} -> {error.code}: {error.read().decode(errors='replace')}")


def main():
    sys.stdout.reconfigure(encoding="utf-8")  # Windows consoles default to a legacy code page
    admin = os.environ.get("ADMIN_TOKEN") or sys.exit("Set ADMIN_TOKEN.")
    username = sys.argv[1] if len(sys.argv) > 1 else "demo"
    password = sys.argv[2] if len(sys.argv) > 2 else secrets.token_urlsafe(9)
    default = pathlib.Path(__file__).parent.parent / "demo" / "shop.json"
    demo = json.loads(pathlib.Path(sys.argv[3] if len(sys.argv) > 3 else default).read_text(encoding="utf-8"))

    call("POST", "/admin/users", {"username": username, "password": password, "shop": demo["shop"]},
         **{"x-admin-token": admin})
    session = call("POST", "/auth/login", {"username": username, "password": password})
    auth = {"Authorization": "Bearer " + session["token"]}

    notebook = call("POST", "/v1/notebooks", {"name": demo["notebook"], "instructions": demo["instructions"],
                                              "persona": demo.get("persona", "sales")}, **auth)
    link = None
    if demo.get("public_link"):
        link = call("POST", f"/v1/notebooks/{notebook['id']}/public-link", {"enabled": True}, **auth)["public_token"]
    for index, source in enumerate(demo["sources"]):
        if index:
            time.sleep(PACE)
        call("POST", f"/v1/notebooks/{notebook['id']}/sources/text", source, **auth)
        print("added:", source["title"], flush=True)

    deadline = time.time() + 300
    while True:
        sources = call("GET", f"/v1/notebooks/{notebook['id']}/sources", **auth)
        if all(s["status"] != "processing" for s in sources):
            break
        if time.time() > deadline:
            sys.exit("Sources are still processing after 5 minutes.")
        time.sleep(3)
    for s in sources:
        print(f"{s['status']:>10}  {s['chunk_count']:>2} chunks  {s['title']}  {s.get('error') or ''}")
    call("POST", "/auth/logout", **auth)

    print(f"\nshop:     {demo['shop']}\nusername: {username}\npassword: {password}")
    if link:
        print(f"chat:     {BASE}/c/{link}")


if __name__ == "__main__":
    main()
