"""Stand-in for the Facebook Graph API, Telegram Bot API and Resend, for end-to-end tests.

Every request is recorded; GET /control/log returns them. POST /control/tg_update
queues an update that the next getUpdates call returns.
"""
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

LOG = []
UPDATES = []
LOCK = threading.Lock()
NEXT_ID = [1]


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, code, data):
        body = json.dumps(data).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle_any(self, method):
        url = urlparse(self.path)
        length = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(length) if length else b""
        try:
            body = json.loads(raw) if raw else None
        except ValueError:
            body = raw.decode(errors="replace")
        path = url.path
        if path == "/control/log":
            with LOCK:
                return self.reply(200, LOG)
        if path == "/control/reset":
            with LOCK:
                LOG.clear()
            return self.reply(200, {"ok": True})
        if path == "/control/tg_update":
            with LOCK:
                body["update_id"] = NEXT_ID[0]
                NEXT_ID[0] += 1
                UPDATES.append(body)
            return self.reply(200, {"ok": True})
        if "getUpdates" not in path:
            with LOCK:
                LOG.append({"at": time.time(), "method": method, "path": path, "query": parse_qs(url.query), "body": body})
        if path.startswith("/graph/"):
            if path.endswith("/me/messages"):
                return self.reply(200, {"recipient_id": (body or {}).get("recipient", {}).get("id"), "message_id": f"m_{time.time_ns()}"})
            if path.endswith("/me/messenger_profile"):
                return self.reply(200, {"result": "success"})
            if path.endswith("/me"):
                return self.reply(200, {"name": "Trang Nhắc Lịch Test", "id": "999000"})
            return self.reply(200, {"name": "Chủ Shop Test", "id": path.rsplit("/", 1)[-1], "success": True})
        if path.startswith("/tg/"):
            method_name = path.rsplit("/", 1)[-1]
            if method_name == "getMe":
                return self.reply(200, {"ok": True, "result": {"id": 1, "is_bot": True, "username": "halocom_test_bot"}})
            if method_name == "getUpdates":
                offset = (body or {}).get("offset", 0)
                for _ in range(20):
                    with LOCK:
                        ready = [u for u in UPDATES if u["update_id"] >= offset]
                    if ready:
                        return self.reply(200, {"ok": True, "result": ready})
                    time.sleep(0.25)
                return self.reply(200, {"ok": True, "result": []})
            chat = str((body or {}).get("chat_id", ""))
            if method_name == "sendMessage" and chat == "-999":
                return self.reply(403, {"ok": False, "error_code": 403, "description": "Forbidden: bot was kicked from the group chat"})
            if method_name == "sendMessage" and chat == "-555":
                return self.reply(400, {"ok": False, "error_code": 400, "description": "Bad Request: group chat was upgraded to a supergroup chat", "parameters": {"migrate_to_chat_id": -100555}})
            return self.reply(200, {"ok": True, "result": {"message_id": 1}})
        if path.startswith("/resend/"):
            if path.endswith("/domains"):
                return self.reply(200, {"data": [{"name": "test.local", "status": "verified"}]})
            return self.reply(200, {"id": "email_1"})
        return self.reply(404, {"error": "unknown"})

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any("POST")


ThreadingHTTPServer(("0.0.0.0", 9000), Handler).serve_forever()
