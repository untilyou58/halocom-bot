# Halocom AI: tổng quan và hướng dẫn cài đặt cho Page Messenger

## 1. Tổng quan

Halocom AI là hệ thống trợ lý AI cho nhiều shop. Mỗi shop có kho tri thức riêng và trả lời khách qua Messenger, link chat công khai hoặc API.

- **Shop (tenant):** một khách hàng của bạn (ví dụ một thầy dạy lái). Có tài khoản đăng nhập, hạn mức tin AI mỗi tháng (mặc định 3.000) và hộp thư riêng.
- **Trợ lý (notebook):** kho tri thức + hướng dẫn cách nói chuyện + vai trò (`sales`, `care`, `advisor`, `lead`). Một Facebook Page gắn vào đúng một trợ lý.
- **Luồng trả lời:** khách nhắn Page → Facebook gọi webhook `/webhooks/messenger` → hệ thống đợi ~6 giây để gộp các tin → tìm 8 đoạn tài liệu liên quan → Claude viết câu trả lời → tách thành các tin ngắn, hiện "đang soạn tin" rồi gửi.
- **Tự động:** ghi nhận khách để lại tên/số điện thoại (`lead`) hoặc tạo đơn; nhớ khách qua tóm tắt hội thoại; nhắn lại khách im lặng (8–21h, trong 23 giờ kể từ tin cuối của khách); chuyển cho người thật khi khiếu nại hoặc khi khách hỏi "người hay bot"; tự im khi thầy trả lời trực tiếp từ hộp thư Page.
- **Địa chỉ:** giao diện web `https://bot.halocomai.com`, chạy trong Docker (`docker compose up -d --build`, app cổng 8787).

**Mô hình cho các thầy dạy lái:** mỗi thầy là một shop riêng (tài khoản, hộp thư, hạn mức riêng). Hệ thống chưa chia sẻ tài liệu giữa các trợ lý, nên phần chung (hồ sơ, quy trình thi, lệ phí nhà nước) phải nạp vào từng thầy. Cách gọn nhất là mỗi thầy một tệp JSON, chép từ `demo/driving-school.json`.

## 2. Tạo tài khoản bằng terminal (PowerShell)

Lỗi `Cannot bind parameter 'Headers'` xảy ra vì `-Headers` của PowerShell phải là bảng băm `@{ ... }`, không phải chuỗi. Dùng các lệnh dưới đây (chạy trong thư mục dự án). Lệnh đầu đọc `ADMIN_TOKEN` từ `.env`:

```powershell
$env:ADMIN_TOKEN = (Get-Content .env | Where-Object { $_ -match '^ADMIN_TOKEN=' }) -replace '^ADMIN_TOKEN=', ''
$base = "http://localhost:8787"   # hoặc https://bot.halocomai.com
```

**Tạo tài khoản admin nền tảng** (thấy mục "Quản lý shop"):

```powershell
$body = @{ username = "admin"; password = "MAT-KHAU-MANH"; shop = "Halocom"; is_admin = $true } | ConvertTo-Json
Invoke-RestMethod -Method Post -Uri "$base/admin/users" -Headers @{ "x-admin-token" = $env:ADMIN_TOKEN } -ContentType "application/json; charset=utf-8" -Body ([Text.Encoding]::UTF8.GetBytes($body))
```

**Tạo shop + tài khoản cho một thầy** (tạo shop mới):

```powershell
$body = @{ username = "thay-nam"; password = "MAT-KHAU-MANH"; shop = "Dạy lái xe thầy Nam" } | ConvertTo-Json
Invoke-RestMethod -Method Post -Uri "$base/admin/users" -Headers @{ "x-admin-token" = $env:ADMIN_TOKEN } -ContentType "application/json; charset=utf-8" -Body ([Text.Encoding]::UTF8.GetBytes($body))
```

Mật khẩu tối thiểu 8 ký tự. Muốn thêm người vào shop đã có thì truyền `tenant_id` thay cho `shop`.

**Tạo shop kèm trợ lý và tri thức từ tệp JSON** (làm một lần cho mỗi thầy; cần Python):

```powershell
$env:PYTHONIOENCODING = "utf-8"
python scripts/seed_demo.py thay-nam MAT-KHAU-MANH teachers/thay-nam.json
```

Tệp JSON gồm `shop`, `notebook`, `instructions`, `persona` (`lead` cho tư vấn tuyển sinh), `public_link` (`true` để bật link chat thử) và `sources` (các tài liệu `{title, text}`). Mẫu: `demo/driving-school.json`.

## 3. Cấu hình app Facebook (app ***)

1. **Cài đặt cơ bản (App settings → Basic):** chép App ID và App Secret. Điền App domains `bot.halocomai.com`; Privacy Policy `https://bot.halocomai.com/privacy`; Terms `https://bot.halocomai.com/terms`; User data deletion `https://bot.halocomai.com/data-deletion`; icon 1024px tại `https://bot.halocomai.com/icon.png`; chọn category.
2. **Thêm vào `.env`:**
   ```
   FB_APP_ID=***
   FB_APP_SECRET=<app secret>
   FB_VERIFY_TOKEN=<chuỗi ngẫu nhiên tự đặt>
   CONTACT_EMAIL=<email hiển thị trên trang chính sách>
   PUBLIC_URL=https://bot.halocomai.com
   ```
   Rồi chạy `docker compose up -d --force-recreate app`.
3. **Use case:** thêm "Engage with customers on Messenger from Meta". Quyền cần: `pages_messaging`, `pages_manage_metadata`, `pages_show_list` (kèm sẵn `business_management`, `public_profile`).
4. **Webhook:** Callback URL `https://bot.halocomai.com/webhooks/messenger`, Verify Token giống `FB_VERIFY_TOKEN`; đăng ký hai trường `messages` và `message_echoes` (để bot biết khi thầy tự trả lời khách).
5. **Facebook Login → Settings:** Valid OAuth Redirect URI là `https://bot.halocomai.com/oauth/facebook/callback`. Nếu app loại Business yêu cầu "configuration ID" mà nút kết nối báo lỗi, cần bổ sung vào code.

Nguồn tài liệu Meta: Messenger Platform (webhooks, getting-started, policy-overview, app-review), Graph API access-levels và rate-limiting, hướng dẫn use case Messenger. Chưa kiểm chứng được: danh sách message tag đầy đủ (có thẻ HUMAN_AGENT 7 ngày), phiên bản Graph API mới nhất, yêu cầu video quay màn hình khi duyệt. Hãy đối chiếu lại trong dashboard.

## 4. Kết nối Page của thầy

**Trước khi Meta duyệt**, app chỉ hoạt động với người có vai trò trong app; tin của khách bình thường sẽ không về tới bot.

1. App roles → Add people: thêm Facebook của thầy là Tester; thầy chấp nhận lời mời.
2. Thầy phải là quản trị viên có toàn quyền của Page; Page đã xuất bản.
3. Trong Meta Business Suite → Hộp thư → Tự động hoá: tắt trả lời tức thì, câu hỏi thường gặp, tin vắng mặt, AI của Meta. Gỡ chatbot khác (Pancake, Fchat…) để khách không nhận hai câu trả lời.
4. Đăng nhập web bằng tài khoản của thầy:
   1. Tạo trợ lý (nếu chưa có).
   2. **Tính cách & cài đặt:** chọn vai trò `lead`, điền hướng dẫn riêng, bật "tự giới thiệu là AI" và nhắn lại khách im lặng.
   3. **Kiến thức:** nạp tài liệu (mục 5).
   4. Thử bằng link chat công khai.
   5. **Kênh kết nối → Kết nối bằng Facebook** → chọn Page.
5. Dùng tài khoản có vai trò trong app nhắn vào Page để thử; xem kết quả ở mục Hội thoại.

## 5. Nạp tri thức

Có hai nơi, đừng nhầm:
- **Kiến thức:** sự thật về dịch vụ (dán văn bản, tải pdf/docx/txt/md/csv, lấy từ trang web).
- **Hướng dẫn riêng:** cách nói chuyện và quy tắc. Mẫu: `templates/instructions.vi.md`.

Mỗi chủ đề một tài liệu:
1. Học phí từng hạng (A1, A, B số sàn, B số tự động…): ghi rõ đã gồm và chưa gồm gì; lệ phí sát hạch và khám sức khoẻ ghi riêng.
2. Ưu đãi, có **ngày hết hạn**.
3. Lịch học, giờ học, bao lâu thì thi.
4. Sân tập, xe tập, địa điểm thi, đưa đón.
5. Hồ sơ và quy trình thi (phần chung).
6. Giới thiệu thầy: kinh nghiệm, tỉ lệ đậu (nếu có số liệu thật), số điện thoại/Zalo.
7. Câu hỏi thường gặp: trả góp, bao đậu, thi rớt, hoàn tiền; ghi rõ những điều **không** cam kết.

Xem và sửa: trong mục Kiến thức, bấm vào tên tài liệu (hoặc nút "Xem / Sửa") để đọc đúng nội dung AI đang dùng và sửa trực tiếp. Bấm Lưu thì AI học lại ngay trong vài giây. Tệp hoặc trang web sau khi sửa sẽ thành ghi chú văn bản (tệp gốc không đổi).

Dạy bằng trò chuyện: lịch sử được lưu lại, mở lại lúc nào cũng xem được đã dạy gì. Mỗi thay đổi hiện thành một dòng ✓; bấm vào để mở ghi chú vừa sửa (hoặc phần Hướng dẫn riêng). "Bắt đầu lại" chỉ làm AI quên đoạn chat cũ để sang chủ đề mới, các thay đổi đã lưu vẫn giữ. AI dạy giờ đọc được cả nội dung tệp và trang web đã nạp, nên có thể sửa chúng khi bạn nói thông tin đã cũ.

Mẹo:
- Nguồn tốt nhất là tin nhắn cũ trên Page: chép câu khách hay hỏi cùng câu trả lời thật của thầy vào "Câu hỏi thường gặp"; bot học được cả cách nói.
- Viết rõ ràng, mỗi dòng một thông tin. Không dùng ảnh chụp bảng giá hay PDF scan (chưa có OCR).
- Khi giá đổi, vào **Dạy AI** và nhắn "Từ 1/1 học phí hạng B tăng lên 23 triệu"; AI tự sửa tài liệu.

## 6. Để bot trả lời tự nhiên như người thật

Trong Hướng dẫn riêng, ghi rõ: xưng "em", gọi khách "anh/chị"; câu ngắn 1–3 câu mỗi tin, không gạch đầu dòng, không in đậm; chỉ xin tên và số điện thoại khi khách đã quan tâm; khi không chắc thì nói "để em hỏi lại thầy" thay vì đoán.

Hệ thống đã có sẵn:
- Đợi khách gõ xong mới trả lời, rồi đánh dấu "đã xem", dừng một chút như đang đọc, hiện "đang soạn tin" theo độ dài câu, và tách thành nhiều tin ngắn.
- Gọi khách theo tên trên Facebook ("chị Thảo ơi") và tự đoán anh/chị từ tên.
- Biết giờ hiện tại ở Việt Nam: nói "chiều nay", "mai" cho đúng, và tự biết ưu đãi nào đã hết hạn.
- Nhắn lại khi khách im lặng, mỗi lần cách gấp đôi lần trước (ví dụ 30 phút, 1 giờ, 2 giờ), lời nhắn khác nhau mỗi lần, và dừng khi khách đã từ chối hoặc đã chốt. Giữ bật "tự giới thiệu là AI" ở tin đầu tiên (luật Việt Nam và chính sách Messenger yêu cầu).

Model ảnh hưởng nhiều nhất tới độ tự nhiên. Khi chạy thử cùng một đoạn hội thoại, `claude-haiku-5-5` còn viết "chị/anh", viết giá đủ "22.110.000đ" và kết câu lặp lại. `claude-sonnet-5-5` gọi đúng "chị Thảo", viết "22tr110" như người gõ, và áp ưu đãi đúng hơn. Muốn đổi thì sửa `LLM_MODEL` trong `.env` (chi phí cao hơn), chạy `docker compose up -d --force-recreate app`, rồi chạy lại `evals/run.py`.

## 7. Gửi Meta duyệt để khách thật nhắn được

1. **Business Verification** cho business portfolio 1173944261661245 (bắt buộc để có Advanced Access).
2. Vì app phục vụ Page của người khác, Meta yêu cầu đăng ký **Tech Provider**.
3. **App Review:** xin Advanced Access cho `pages_messaging`, `pages_manage_metadata`, `pages_show_list`. Mỗi quyền cần mô tả cách dùng, video quay màn hình (đăng nhập web → Kênh kết nối → Kết nối bằng Facebook → chọn Page → nhắn Page → bot trả lời → xem hội thoại) và một tài khoản thử cho người duyệt.
4. Được duyệt thì chuyển app sang **Live**.

## 8. Vận hành và giới hạn của Facebook

- Xem mục Hội thoại hằng ngày. Thầy bấm "Tiếp quản" hoặc trả lời thẳng trên Page thì bot im.
- Chỉ được nhắn khách trong **24 giờ** kể từ tin cuối của khách (hệ thống đã tuân theo; nhắn lại chủ động dừng ở 23 giờ).
- Webhook phải phản hồi trong vài giây; lỗi liên tục 1 giờ thì Facebook ngắt đăng ký Page. Giữ máy chủ và tunnel luôn chạy.
- Chạy `evals/run.py` sau mỗi lần sửa hướng dẫn hoặc đổi model.
