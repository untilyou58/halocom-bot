"""Clicks through the calendar like a user. Usage: python ui_check.py <username>"""
import json
import sys
import urllib.request

from playwright.sync_api import sync_playwright

BASE = "http://app:8787"


def api(method, path, token, body=None):
    req = urllib.request.Request(BASE + path, data=json.dumps(body).encode() if body is not None else None, method=method,
                                 headers={"content-type": "application/json", "authorization": "Bearer " + token})
    return json.loads(urllib.request.urlopen(req).read() or "null")


login = urllib.request.Request(BASE + "/auth/login", data=json.dumps({"username": sys.argv[1], "password": "matkhau123"}).encode(),
                               headers={"content-type": "application/json"}, method="POST")
token = json.loads(urllib.request.urlopen(login).read())["token"]
items = api("GET", "/v1/content", token)
target = next(i for i in items if i["shoot_at"] and i["shoot_at"][17:19] != "00")
problems, ok = [], []

with sync_playwright() as p:
    browser = p.chromium.launch()
    page = browser.new_page(viewport={"width": 1280, "height": 860}, locale="vi-VN", timezone_id="Asia/Ho_Chi_Minh")
    page.on("pageerror", lambda e: problems.append(str(e)))
    page.goto(BASE + "/")
    page.evaluate(f"localStorage.setItem('hc_token', '{token}')")
    # Deep link from a reminder opens the video directly.
    page.goto(BASE + f"/#content/{target['id']}")
    page.reload()
    page.wait_for_selector("dialog.item-dialog", timeout=8000)
    ok.append("deep link #content/<id> opens the video")
    page.locator("dialog.item-dialog textarea[placeholder='Ghi chú riêng của shop']").fill("Ghi chú sửa từ giao diện")
    page.locator("dialog.item-dialog button[type=submit]").click()
    page.wait_for_selector(".toast", timeout=8000)
    toast = page.locator(".toast").first.inner_text()
    after = api("GET", f"/v1/content/{target['id']}", token)
    (ok if toast == "Đã lưu" else problems).append(f"save toast: {toast}")
    (ok if after["shoot_at"] == target["shoot_at"] and after["publish_at"] == target["publish_at"] else problems).append(
        f"times unchanged with seconds ({target['shoot_at']} -> {after['shoot_at']})")
    (ok if after["notes"] == "Ghi chú sửa từ giao diện" else problems).append("notes saved")

    # Add a video by hand without AI.
    page.get_by_role("button", name="Thêm video").first.click()
    page.locator("dialog input[placeholder='Ví dụ: Review son lì mới']").fill("Video thêm tay từ giao diện")
    page.locator("dialog .toggle input[type=checkbox]").uncheck()
    page.locator("dialog button[type=submit]", has_text="Thêm").click()
    page.wait_for_selector("dialog.item-dialog", timeout=8000)
    added = [i for i in api("GET", "/v1/content", token) if i["title"] == "Video thêm tay từ giao diện"]
    (ok if added and added[0]["publish_at"] and set(added[0]["platforms"]) == {"tiktok", "facebook"} else problems).append("manual add creates a scheduled video")
    page.keyboard.press("Escape")
    page.wait_for_timeout(500)
    # With the app open, a reminder link opens the video without reloading.
    page.evaluate(f"location.hash = '#content/{target['id']}'")
    page.wait_for_selector("dialog.item-dialog", timeout=8000)
    ok.append("deep link works while the app is open")
    page.keyboard.press("Escape")
    page.wait_for_timeout(500)
    # Clicking a day in the month opens the add dialog for that day.
    page.get_by_role("button", name="Tháng", exact=True).click()
    page.wait_for_timeout(800)
    page.locator(".cal-day").nth(20).click(position={"x": 40, "y": 90})
    page.wait_for_selector("dialog input[type=datetime-local]", timeout=5000)
    value = page.locator("dialog input[type=datetime-local]").first.input_value()
    (ok if value.endswith("T19:30") else problems).append(f"day click pre-fills 19:30 ({value})")
    browser.close()

for line in ok:
    print("PASS", line)
for line in problems:
    print("FAIL", line)
sys.exit(1 if problems else 0)
