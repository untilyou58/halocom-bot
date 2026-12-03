# Pancake — trợ lý tri thức đa tenant (kiểu NotebookLM) có public API

Mỗi shop (tenant) có API key riêng, tạo các notebook, nạp tài liệu (file, URL, văn bản)
và chat với nội dung đó; câu trả lời kèm trích nguồn. Backend Rust (axum) + Postgres/pgvector,
trả lời bằng Claude, embedding qua Voyage hoặc OpenAI.

## Chạy

```bash
cp .env.example .env        # điền ADMIN_TOKEN, ANTHROPIC_API_KEY, EMBED_API_KEY
docker compose up -d --build
```

API chạy ở `http://localhost:8787`. Migration tự chạy khi app khởi động.

Máy Windows này chưa có MSVC linker nên build và test đều chạy trong Docker:

```bash
docker run --rm -v "${PWD}:/app" -v pancake_cargo:/usr/local/cargo/registry \
  -v pancake_target:/target -e CARGO_TARGET_DIR=/target -w /app rust:1-bookworm cargo test
```

## Giao diện web và chia sẻ cho người khác thử

Mở `http://localhost:8787` và đăng nhập bằng tên đăng nhập và mật khẩu. Mỗi tài khoản thuộc
một shop; người dùng không cần biết API key nào (key Claude và embedding của nền tảng dùng chung
cho mọi shop, nằm trong `.env`).

Tạo tài khoản (chỉ người vận hành; `shop` tạo shop mới, hoặc truyền `tenant_id` để thêm người vào
shop đã có):

```bash
curl -X POST localhost:8787/admin/users -H "x-admin-token: $ADMIN_TOKEN"   -H "content-type: application/json"   -d '{"username":"shop-a","password":"it-nhat-8-ky-tu","shop":"Shop A"}'
```

Tạo shop mẫu Halo Basic (bảng giá, bảng size, giao hàng, đổi trả, câu hỏi thường gặp trong
`demo/shop.json`) kèm một tài khoản; mật khẩu được in ra nếu không truyền vào:

```bash
ADMIN_TOKEN=... python scripts/seed_demo.py demo [mật-khẩu]
```

Tạo một shop khác từ tệp JSON của riêng nó (ví dụ trung tâm dạy lái xe, vai trò `lead`, bật sẵn
link chat công khai):

```bash
ADMIN_TOKEN=... python scripts/seed_demo.py hoangbang [mật-khẩu] demo/driving-school.json
```

Tạo quản trị viên nền tảng (thấy mục "Quản lý shop"): thêm `"is_admin": true` vào lệnh
`/admin/users` ở trên.

Phiên đăng nhập có hạn 30 ngày. Nhập sai 8 lần trong 10 phút thì tài khoản đó bị khoá đăng nhập
tạm thời. Người dùng tự đổi mật khẩu trong menu tài khoản; chưa có tự đăng ký.

### Các mục trong giao diện

- **Tổng quan**: số hội thoại, khách chờ nhân viên, khách cần liên hệ, đơn chờ, tin nhắn 7 ngày,
  hạn mức tin AI của tháng.
- **Hội thoại**: hộp thư mọi kênh. Nhân viên bấm "Tiếp quản" hoặc trả lời trực tiếp thì AI dừng ở
  hội thoại đó cho tới khi bấm "Trả lại cho AI".
- **Khách & đơn hàng**: khách để lại tên và số điện thoại (vai trò `lead`), đơn hàng (các vai trò
  còn lại), kèm trạng thái xử lý.
- **Dạy AI**: chủ shop nhắn điều vừa thay đổi hoặc đính kèm tệp; AI hỏi lại nếu thiếu rồi tự sửa
  ghi chú kiến thức hoặc hướng dẫn (`POST /v1/notebooks/{id}/train`).
- **Kiến thức**: dán nội dung, tải tệp, lấy từ trang web.
- **Tính cách & cài đặt**: vai trò (`sales` chốt đơn, `care` chăm sóc, `advisor` tư vấn, `lead`
  tư vấn và lấy thông tin liên hệ), hướng dẫn riêng, nhắn lại khi khách im lặng (số phút, số lần;
  chỉ gửi trong khung giờ `FOLLOWUP_FROM_HOUR`–`FOLLOWUP_UNTIL_HOUR`, mặc định 8–21h giờ Việt
  Nam), tự giới thiệu là AI.
- **Kênh kết nối**: link chat công khai `/c/{token}` (không cần tài khoản, có giới hạn tần suất
  theo người, địa chỉ và link), Messenger, khoá API.
- **Quản lý shop** (quản trị viên): tạo shop và tài khoản, hạn mức tin AI mỗi tháng (mặc định
  3.000), tạm khoá, đặt lại mật khẩu, xoá.

Kết nối Messenger bằng nút "Kết nối bằng Facebook": đặt `FB_APP_ID`, `FB_APP_SECRET`,
`FB_VERIFY_TOKEN` (và `PUBLIC_URL` nếu chạy sau proxy) trong `.env`; trên Meta for Developers khai
báo webhook `https://<tên-miền>/webhooks/messenger` (sự kiện `messages`) và Valid OAuth Redirect URI
`https://<tên-miền>/oauth/facebook/callback`. Chủ shop đăng nhập Facebook, chọn Trang; hệ thống tự
đăng ký nhận tin nhắn của Trang và huỷ đăng ký khi bấm "Ngắt kết nối". Ứng dụng cần được Meta duyệt
quyền `pages_messaging`, `pages_manage_metadata`, `pages_show_list` trước khi người ngoài dùng được.

Trí nhớ về khách: mỗi lần gọi model chỉ gửi 10 tin gần nhất; cứ 4 tin, phần cũ được tóm lại thành ghi
chú về khách (`conversations.memory`) và đưa vào các lần trả lời sau, nên hội thoại dài không tràn
ngữ cảnh mà AI vẫn nhớ khách. Khi khách hỏi "người hay bot", AI không trả lời mà chuyển hội thoại cho
nhân viên.

Khi dịch vụ embedding bị giới hạn tốc độ hoặc lỗi, chat vẫn trả lời bằng các đoạn đầu của kho kiến
thức (đủ cho shop ít dữ liệu) thay vì báo lỗi cho khách.

Đưa app ra internet bằng Cloudflare Quick Tunnel (không cần tài khoản Cloudflare):

```bash
docker compose --profile tunnel up -d
docker compose logs tunnel        # tìm dòng https://xxxx.trycloudflare.com
docker compose --profile tunnel stop tunnel   # tắt đường công khai khi thử xong, app vẫn chạy
```

Địa chỉ trycloudflare.com đổi mỗi lần khởi động lại tunnel. Lưu ý khi công khai: mỗi tin nhắn và
mỗi tài liệu nạp vào đều tốn tiền API của bạn; mỗi shop có hạn mức tin AI theo tháng.

## API

Tạo tenant kèm API key để tích hợp từ hệ thống khác (chỉ người vận hành; key chỉ hiện một lần):

```bash
curl -X POST localhost:8787/admin/tenants -H "x-admin-token: $ADMIN_TOKEN" \
  -H "content-type: application/json" -d '{"name":"Shop A"}'
```

Các API còn lại dùng `Authorization: Bearer pk_...` (hoặc token phiên do `POST /auth/login` trả về):

| Method | Đường dẫn | Nội dung |
|---|---|---|
| POST | `/v1/notebooks` | `{"name", "instructions"}` — `instructions` là kịch bản/giọng điệu riêng của shop |
| GET | `/v1/notebooks` | danh sách notebook |
| DELETE | `/v1/notebooks/{id}` | xoá notebook và toàn bộ dữ liệu của nó |
| POST | `/v1/notebooks/{id}/sources/file` | multipart, field `file` (pdf, docx, html, txt, md, csv; tối đa 25 MB) |
| POST | `/v1/notebooks/{id}/sources/url` | `{"url"}` — tải một trang web công khai |
| POST | `/v1/notebooks/{id}/sources/text` | `{"title", "text"}` |
| GET | `/v1/notebooks/{id}/sources` | danh sách nguồn và trạng thái `processing` / `ready` / `failed` |
| DELETE | `/v1/sources/{id}` | xoá một nguồn |
| POST | `/v1/notebooks/{id}/chat` | `{"message", "conversation_id"?, "external_id"?, "web_search"?}` |

Nạp nguồn chạy nền: API trả `202` ngay, xem trạng thái qua danh sách nguồn.

Chat trả về `{"conversation_id", "answer", "citations", "handoff"}`. Trong `answer` có đánh số
`[1]`, `[2]` khớp với `citations`; gửi `"citation_markers": false` để bỏ các số này khi đẩy câu
trả lời sang Messenger/Zalo. `handoff: true` nghĩa là bot đề nghị nhân viên tiếp quản (khiếu nại,
đòi hoàn tiền, câu hỏi an toàn sức khoẻ...). `order` chứa đơn hàng vừa được tạo trong lượt đó.

Truyền `external_id` (PSID Messenger, user id Zalo) để mỗi khách luôn rơi vào cùng một hội thoại
mà không cần lưu `conversation_id`.

System prompt nằm ở `src/prompts/system.md`. Mẫu `instructions` tiếng Việt cho shop điền nằm ở
`templates/instructions.vi.md`, lấy qua `GET /v1/instruction-template`.

## Đơn hàng và chuyển cho nhân viên

Khi khách xác nhận đơn, bot gọi tool `create_order`: đơn được lưu ở trạng thái `pending` và bot
báo mã đơn (`DH...`) cho khách. Giá trong đơn là giá bot đọc từ tài liệu của shop, nên nhân viên
cần xác nhận trước khi giao.

| Method | Đường dẫn | Nội dung |
|---|---|---|
| GET | `/v1/notebooks/{id}/orders` | đơn hàng mới nhất |
| GET | `/v1/notebooks/{id}/handoffs` | hội thoại đang chờ nhân viên |
| GET | `/v1/conversations/{id}/messages` | nội dung một hội thoại |
| POST | `/v1/conversations/{id}/resume` | nhân viên xử lý xong, bot trả lời tiếp |

Trên Messenger, hội thoại đã `handoff` thì bot im lặng (vẫn lưu tin nhắn của khách) cho tới khi
gọi `resume`.

## Messenger

Nền tảng dùng một Facebook App chung; mỗi shop kết nối Page của mình.

1. Tạo app ở Meta for Developers, thêm sản phẩm Messenger. Điền `FB_APP_SECRET` (App Secret) và
   `FB_VERIFY_TOKEN` (chuỗi tự đặt) vào `.env`.
2. Khai báo webhook: Callback URL `https://<tên-miền>/webhooks/messenger`, Verify Token giống
   `FB_VERIFY_TOKEN`, đăng ký sự kiện `messages`. Facebook yêu cầu HTTPS công khai; khi thử trên
   máy cá nhân cần một tunnel (ngrok, cloudflared).
3. Với mỗi Page: lấy Page Access Token, đăng ký Page với app, rồi gọi
   `POST /v1/notebooks/{id}/channels/messenger` với `{"page_id", "page_access_token"}`.
4. Để Page của người ngoài app dùng được, app phải qua App Review với quyền `pages_messaging`.

`GET /v1/notebooks/{id}/channels` liệt kê kênh, `DELETE /v1/channels/{id}` ngắt kết nối.

## Kiểm tra tự động

`evals/scenarios.json` chứa các tình huống tiếng Việt (không dấu, mặc cả, chốt đơn, khiếu nại,
giả danh chủ shop, câu hỏi sức khoẻ). Chạy lại sau mỗi lần sửa prompt hoặc đổi model:

```bash
BASE_URL=http://localhost:8787 ADMIN_TOKEN=... python evals/run.py
```

## Chưa có

- Zalo OA.
- Tin nhắn nhân viên trả lời từ hộp thư Page chưa được lưu vào lịch sử hội thoại.
- Thông báo cho nhân viên khi có đơn mới hoặc hội thoại cần xử lý (hiện phải gọi API để xem).
- Page Access Token đang lưu dạng văn bản thường trong database, chưa mã hoá.
- Danh mục sản phẩm có cấu trúc (giá, tồn kho) — hiện giá lấy từ tài liệu.
- Đồng bộ Google Drive (cần OAuth client của Google Cloud).
- Streaming câu trả lời, giới hạn tần suất và hạn mức theo tenant, billing.
- PDF scan (ảnh) chưa đọc được vì chưa có OCR.
