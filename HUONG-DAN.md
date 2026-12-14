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
2. **Nhập key:** đăng nhập tài khoản quản trị, vào **Quản trị → Cài đặt hệ thống → Facebook App**. Điền:
   - App ID;
   - App Secret;
   - Verify token: một chuỗi ngẫu nhiên tự đặt;
   - Login configuration ID: chỉ cần khi dùng Facebook Login for Business.

   Bấm **Lưu**, rồi **Kiểm tra**. Lưu xong là có hiệu lực ngay, không cần khởi động lại. Chỉ `CONTACT_EMAIL` và `PUBLIC_URL` vẫn nằm trong `.env`. Giá trị nhập trên trang thay cho giá trị trong `.env`.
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

Model ảnh hưởng nhiều nhất tới độ tự nhiên. Khi chạy thử cùng một đoạn hội thoại, `claude-haiku-5-5` còn viết "chị/anh", viết giá đủ "22.110.000đ" và kết câu lặp lại. `claude-sonnet-5-5` gọi đúng "chị Thảo", viết "22tr110" như người gõ, và áp ưu đãi đúng hơn. Muốn đổi thì chọn model ở **Quản trị → Cài đặt hệ thống → AI (Claude)** (chi phí cao hơn), rồi chạy lại `evals/run.py`.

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

## 9. Nội dung: hồ sơ kênh, lộ trình, kịch bản và nhắc lịch

Mục **Nội dung** (nhóm Truyền thông) giúp shop làm video ngắn đều đặn mà không cần người làm content riêng. AI chỉ dùng hồ sơ kênh và kiến thức của trợ lý đang chọn, nên giá và chính sách khớp với bot trả lời khách. **Không có thông tin thì AI không tự bịa.** Ví dụ, chưa có học phí hạng C1 thì kịch bản không nêu số tiền, và phần kiểm tra sẽ cảnh báo.

### Bố cục trang

Đầu trang là **sơ đồ 7 bước**, giống sơ đồ vận hành:

| Bước | Dùng để |
|---|---|
| 1. Hồ sơ kênh | AI tìm hiểu bạn là ai, nói chuyện thế nào, kênh nói về gì |
| 2. Mẫu tham khảo | Chọn tối đa 2 mẫu video để AI viết theo (không bắt buộc) |
| 3. Lộ trình | Lên kế hoạch 7/14/30 ngày, AI xếp lịch quay và đăng |
| 4. Làm video | Viết kịch bản, duyệt, xem lịch và kho content |
| Kết quả & học | Nhập kết quả, AI rút ra điều nên làm tiếp (chạy xuyên suốt) |
| Rào chắn | Các quy tắc kiểm tra mọi kịch bản (áp dụng mọi bước) |
| Bản sau | Những việc chưa làm: tìm video thật, nối bot bán hàng, so sánh giữa khách |

Mỗi bước hiện trạng thái ngắn, ví dụ "Bản nháp, cần xác nhận". Bước nên làm tiếp có nhãn **Làm tiếp**. Dưới sơ đồ là một dòng giải thích bước đang mở và nút sang bước sau.

Trong mỗi bước, **cột bên trái liệt kê các mục**. Bấm một mục để nhảy tới mục đó, không phải kéo dài. Chấm xanh là mục đã xong, chấm cam là mục còn thiếu. Mỗi mục có nút riêng (Lưu, Thêm, Đọc lại Fanpage…). Mục nào AI giúp được thì có nút **AI gợi ý**.

Nút **Trợ lý AI** ở góc trên mở hoặc đóng khung chat với trợ lý nội dung. Trên màn hình rộng, khung này mở sẵn.

Góc trên còn có:
- **+ Tạo video**: tạo nhanh một video từ bất kỳ bước nào. Nhập tên và nội dung chính, chọn ngày đăng (**Hôm nay**, **Ngày mai** hoặc **Chưa đặt**), để tích **Nhờ AI viết kịch bản** rồi bấm **Tạo**. Sau 20–60 giây, kịch bản mở ra để đọc, sửa và duyệt.
- **?**: hướng dẫn nhanh, gồm: xem kịch bản AI viết ở đâu, tạo nhanh một video để đăng, đặt lịch quay và đăng, lên kế hoạch cả tuần hoặc cả tháng, bắt đầu từ đâu, vì sao chưa duyệt được, nhập kết quả. Mỗi câu có nút đưa thẳng tới chỗ cần làm. Mỗi bước cũng có nút **? Hướng dẫn** mở đúng câu của bước đó.

Halocom chưa tự đăng bài. Bấm **Chép** ở ô caption trong thẻ Kịch bản rồi đăng lên Fanpage hoặc TikTok. Hệ thống tự nhận ra bài trên Fanpage (theo caption và giờ đăng) để lấy kết quả.

### Bước 1. Hồ sơ kênh

Mỗi shop có một hồ sơ kênh. Có ba cách bắt đầu:

1. **Chọn phong cách có sẵn** của ngành (ngành lái xe có 8 phong cách, ví dụ "Thầy kiên nhẫn", "Hỏi nhanh đáp gọn"). Cách này không tốn AI.
2. **Trả lời 5 câu hỏi.** AI gợi ý phong cách và soạn hồ sơ.
3. **Phân tích Fanpage**, có thể dán thêm vài bài cũ. AI đọc bài, reel và số liệu của Page để soạn hồ sơ.

Hồ sơ chia thành các mục: Hiện trạng, Mục tiêu, Phong cách, Người dẫn, Định vị, Giọng nói, Cấu trúc, Hình ảnh, Trụ cột, Luật riêng, Nhận xét bài cũ, Xác nhận. Bấm **AI gợi ý** ở một mục để AI viết lại riêng mục đó từ kiến thức và Fanpage. Có thể gõ thêm yêu cầu, ví dụ "tăng mẹo lái xe, giảm tuyển sinh". AI giữ những gì chủ kênh đã nhập, kèm một câu giải thích. Gợi ý chưa được lưu: bấm **Hoàn tác** nếu không ưng, hoặc **Lưu hồ sơ** ở thanh dưới cùng. Ở mục **Xác nhận**, bấm **Lưu và xác nhận**. Mỗi lần lưu thành một phiên bản và quay lại được.

**Hiện trạng** lấy người theo dõi, lượt xem, thời gian xem và tin nhắn từ Fanpage (bấm **Đọc lại Fanpage**; hệ thống cũng tự đọc lại sau mỗi 15 phút khi số liệu đã cũ). Từ đó, hệ thống xếp kênh vào một trong ba giai đoạn **Xây nền / Tạo tin tưởng / Chốt khách**, kèm lý do và số video nên đăng mỗi tuần. Nếu chủ kênh tự nhập số ở mục **Mục tiêu**, hệ thống dùng số của chủ kênh. Việc đọc số liệu cần quyền `read_insights`, nên shop kết nối Page trước khi có quyền này phải kết nối lại.

### Bước 2. Mẫu tham khảo

Chọn tối đa **2 mẫu** video (ví dụ "Mẹo trong 3 bước", "Có bằng mà không dám lái"). Lộ trình và kịch bản sẽ ưu tiên các mẫu này. Gõ chủ đề rồi bấm **Nhờ AI chọn mẫu**: AI chọn 1–2 mẫu kèm lý do, bấm **Dùng các mẫu này** để lưu. Bước này còn có các mẫu shop tự lưu, phong cách chính/phụ và kịch bản mẫu.

### Bước 3. Lộ trình

Mở mục **Lộ trình mới**, chọn 7, 14 hoặc 30 ngày và một trong ba hướng:
- **A. Chiến dịch**: dùng giá, ưu đãi và hạn chót do chủ kênh nhập trong mục **Chiến dịch**. Đây là nguồn duy nhất cho số tiền và ngày tháng trong kịch bản.
- **B. Khán giả**: chọn một nhóm trong mục **Nhóm khán giả**.
- **C. Xây thương hiệu**.

AI đưa ra danh sách ý tưởng, chia theo tuần. Hệ thống kiểm tra số video, tỷ lệ giữa các trụ cột, không để hai video liền nhau cùng dạng, không để một trụ cột lặp ba lần liền, rồi tự xếp giờ đăng và gom các video cần quay vào cùng buổi. Mỗi ý tưởng có nút **Sửa**, **AI đổi** và **✕**. Bấm **Duyệt** để đưa cả lộ trình vào lịch, kèm nhắc giờ quay và giờ đăng.

### Bước 4. Làm video

- **Việc cần làm**: video cần viết kịch bản, kịch bản chờ duyệt, sắp quay, sắp đăng.
- **Lịch**: theo tháng hoặc danh sách. Màu cam là giờ quay, màu xanh là giờ đăng, dấu ✓ là kịch bản đã duyệt.
- **Ý tưởng chưa xếp lịch** và **Kho content** (mọi video kèm trạng thái và số lỗi cần xem).

Bấm vào một video để mở 5 thẻ:

| Thẻ | Dùng để |
|---|---|
| Kịch bản | Video chưa có kịch bản: AI hỏi nhanh 2–3 câu (bỏ qua được), chọn mẫu, rồi viết. Kịch bản có hook 3 giây đầu, từng cảnh kèm lời thoại, góc máy, bối cảnh, đạo cụ, khung hình và chữ trên hình, rồi CTA, caption và hashtag. Video đã có kịch bản: sửa tay, **Nhờ AI sửa**, **Đổi mẫu** hoặc **Viết lại từ đầu**. |
| Hướng dẫn quay | Bản rút gọn để mang theo khi quay: chuẩn bị gì, từng cảnh nói gì, quay thế nào. Có nút chép danh sách cảnh. |
| Kiểm tra | Lỗi hệ thống tìm thấy, kèm câu trích và vị trí (ví dụ "Cảnh 3 – lời thoại"). |
| Kết quả | Gắn bài đã đăng trên Fanpage (hệ thống tự ghép theo caption và giờ đăng) hoặc tự nhập lượt xem, tin nhắn, khách để lại số. |
| Thông tin | Tên, dạng video, trụ cột, giờ quay, giờ đăng, nền tảng. |

**Kiểm tra trước khi duyệt.** Mỗi kịch bản qua hai lớp:
- hệ thống dò các cụm từ cấm hoặc cần cẩn trọng của ngành (ví dụ "bao đậu", "cam kết 100%"), số tiền không có trong kiến thức hay chiến dịch, và ngày nằm ngoài chiến dịch;
- AI đọc lại để tìm thông tin chưa có nguồn, lời hứa quá đà, và người hoặc nơi chốn cần xin phép.

Lỗi **chặn** (cụm từ cấm, số tiền không có nguồn) phải sửa xong mới duyệt được. Các cảnh báo còn lại, chủ kênh tự xem rồi tích "đã xem". Trạng thái kịch bản đi từ **Nháp** sang **Chờ duyệt** rồi **Đã duyệt**. Sửa kịch bản đã duyệt thì kịch bản quay về Chờ duyệt. Khi duyệt có thể tích "dùng làm ví dụ" để AI viết các video sau giống giọng này, hoặc "lưu thành mẫu" của shop.

### Kết quả & học

Các mục: Nhập kết quả, Gợi ý từ AI, Số liệu kênh, Theo trụ cột, Từng video, Bài Fanpage, Điều AI đã học, Chi phí AI. Bấm **Xem lại bằng số liệu mới**: AI cho biết dạng video nào hiệu quả, nên làm gì tiếp, và đề xuất tỷ lệ trụ cột mới; đồng ý thì bấm áp dụng vào hồ sơ. Nhóm nào còn ít video thì AI ghi rõ là mới chỉ là dấu hiệu. Khi chủ kênh sửa kịch bản, AI tự rút ra thói quen (ví dụ "thích hook ngắn, nêu con số ngay câu đầu"). Thói quen học sai thì xoá ở mục **Điều AI đã học**.

### Rào chắn

Mỗi kịch bản qua hai lớp kiểm tra:
- hệ thống dò các cụm từ cấm hoặc cần cẩn trọng của ngành (ví dụ "bao đậu", "cam kết 100%"), số tiền không có trong kiến thức hay chiến dịch, và ngày nằm ngoài chiến dịch;
- AI đọc lại để tìm thông tin chưa có nguồn, lời hứa quá đà, và người hoặc nơi chốn cần xin phép.

Lỗi **chặn** (cụm từ cấm, số tiền không có nguồn) phải sửa xong mới duyệt được. Các cảnh báo còn lại, chủ kênh tự xem rồi tích "đã xem". Trạng thái kịch bản đi từ **Nháp** sang **Chờ duyệt** rồi **Đã duyệt**. Sửa kịch bản đã duyệt thì kịch bản quay về Chờ duyệt. Khi duyệt có thể tích "dùng làm ví dụ" hoặc "lưu thành mẫu" của shop.

Bước **Rào chắn** liệt kê các kịch bản cần xem, 3 quy tắc cố định (không cam kết đậu; giá và ưu đãi chỉ lấy từ dữ liệu đã nhập; nội dung luật giao thông phải có người duyệt), các cụm từ của ngành và **luật riêng** của shop (sửa được, có AI gợi ý).

### Trợ lý nội dung

Nhắn như nhờ người làm content, ví dụ "Lên lộ trình 14 ngày xây kênh, mỗi tuần 3 video", "Viết kịch bản cho video đang mở, giọng gần gũi hơn", "Dời các video tuần này sang tuần sau" hay "Video tuần trước có 1.200 lượt xem, 8 tin nhắn". Trợ lý biết chủ kênh đang mở bước nào, video nào hay lộ trình nào. Trợ lý tạo, sửa, dời và xoá được video, lập lộ trình, ghi kết quả và thêm quy tắc vào hồ sơ. Mỗi thay đổi hiện thành một thẻ nhỏ dưới câu trả lời. Bấm **Chủ đề mới** để trợ lý bắt đầu lại; lịch sử chat vẫn còn.

### Nhắc lịch

Mỗi người dùng tự chọn nơi nhận ở mục **Thông báo → Thêm nơi nhận**. Mỗi nơi nhận ghi rõ gửi tới tài khoản nào và gửi từ Trang hay bot nào:

| Nơi nhận | Ai gửi | Ai nhận | Ghi chú |
|---|---|---|---|
| Trong app | Halocom AI | người dùng đó | Luôn có. Bật thêm thông báo trình duyệt để thấy cả khi đang ở tab khác. |
| Tài khoản Telegram của tôi | bot Telegram của nền tảng | tài khoản Telegram bấm Start | Ổn định nhất, miễn phí, không giới hạn thời gian. |
| Nhóm Telegram của shop | bot Telegram của nền tảng | cả nhóm chat | Thêm bot vào nhóm (link `startgroup`), cả team cùng thấy. Nhiều người cùng nối một nhóm thì mỗi tin chỉ gửi một lần. |
| Messenger qua Trang của shop | Trang Facebook shop đã kết nối | tài khoản Facebook gửi mã cho Trang | Không cần Trang riêng. Chỉ mã kết nối và nút bấm trên tin nhắc bị chặn lại, còn tin nhắn thường của nhân viên (và của khách) vẫn qua AI như cũ. |
| Messenger qua Trang Halocom Nhắc lịch | Trang riêng của nền tảng | tài khoản Facebook bấm Bắt đầu | Không lẫn với tin của khách. |
| Email | Resend | hộp thư đã xác nhận bằng mã 6 số | |

Với mỗi nơi nhận, người dùng bật hoặc tắt riêng từng loại tin: **Lịch quay**, **Lịch đăng**, **Tóm tắt buổi sáng**, **Video dựng xong**. Mỗi nơi nhận cũng có nút Gửi thử, Tạm dừng và Gỡ. Khi gửi lỗi, thẻ ghi rõ lý do, ví dụ "bot đã bị xoá khỏi nhóm" hay "ngoài 24 giờ của Messenger". Nhóm Telegram được nâng cấp thành supergroup thì hệ thống tự theo địa chỉ mới.

Facebook chỉ cho Trang nhắn trong 24 giờ kể từ tin cuối người đó gửi, và từ 27/4/2026 đã bỏ các thẻ cho phép nhắn ngoài 24 giờ. Vì vậy:
- mỗi tin nhắc qua Messenger đều có nút bấm nhanh ("Đã quay xong", "1 giờ nữa", "Dời sang mai"), và mỗi lần bấm là mở lại 24 giờ;
- khi 24 giờ sắp hết mà người đó còn lịch phía trước và không có kênh nào khác, hệ thống hỏi trước một lần.

Hệ thống nhắc trước giờ quay và giờ đăng (mặc định 1 giờ, mỗi người tự đổi). Nhiều video cùng một buổi quay được gộp thành một tin. Mỗi sáng có tin tóm tắt lịch trong ngày, chỉ gửi vào ngày có việc.

### Bật các kênh (quản trị viên)

Mọi key nhập ở **Quản trị → Cài đặt hệ thống**. Chỉ tài khoản quản trị thấy và sửa được trang này. Key bí mật chỉ hiện 4 ký tự cuối. Lưu xong có hiệu lực ngay. Bấm **Kiểm tra** để gọi thử dịch vụ thật.

1. **Telegram:** nhắn @BotFather, gõ `/newbot`, đặt tên (ví dụ Halocom Nhắc lịch), nhận token, rồi dán vào ô **Bot token**. Không cần cấu hình webhook vì hệ thống tự hỏi Telegram mỗi lúc.
2. **Messenger:**
   - Tạo một Trang Facebook riêng, ví dụ "Halocom Nhắc lịch". **Không dùng Trang của shop**, vì mọi tin gửi tới Trang này đều do bộ nhắc lịch xử lý, không qua AI.
   - Trong app Facebook hiện có, vào Messenger > Settings, thêm Trang và tạo Page Access Token.
   - Điền **Page ID** và **Page access token**. Lưu xong, hệ thống tự kiểm tra token, đăng ký nhận tin của Trang và cài nút "Bắt đầu".
   - Trong phần Webhooks của app, bật thêm trường `messaging_postbacks` và `messaging_referrals`. Hai trường này cũng cần cho cách "Messenger qua Trang của shop": khi người dùng chọn cách này, hệ thống tự đăng ký thêm hai trường cho Trang của shop.
   - Người dùng nhắn Trang này cũng phải qua App Review như mục 7, trừ khi họ có vai trò trong app.
3. **Email:** tạo tài khoản resend.com, xác minh tên miền, rồi điền **Resend API key** và **Email gửi đi** (ví dụ `Halocom <nhaclich@tenmien-cua-ban>`).

Sau đó mỗi người dùng tự chọn nơi nhận nhắc ở mục **Thông báo**.

### Chi phí AI (đo trên tài khoản chạy thử ngày 14/12/2026)

| Việc | Model | Thời gian | Chi phí |
|---|---|---|---|
| Phân tích Fanpage và soạn hồ sơ kênh | `claude-sonnet-5-5` | khoảng 30 giây | khoảng 0,08 USD |
| Lộ trình 14 ngày (6 video) | `claude-sonnet-5-5` | khoảng 30 giây | khoảng 0,07 USD |
| Hỏi nhanh trước khi viết | `claude-haiku-5-5` | khoảng 6 giây | dưới 0,002 USD |
| Viết một kịch bản đầy đủ | `claude-sonnet-5-5` | 15–25 giây | khoảng 0,05 USD |
| AI kiểm tra một kịch bản | `claude-haiku-5-5` | khoảng 7 giây | dưới 0,002 USD |
| Nhận xét hiệu quả kênh | `claude-sonnet-5-5` | khoảng 15 giây | khoảng 0,035 USD |
| Nhận xét giai đoạn, học từ lần sửa | `claude-haiku-5-5` | 2–4 giây | dưới 0,001 USD |

Một tháng làm 12 video (hồ sơ, hai lộ trình, 12 kịch bản kèm vài lần sửa) tốn khoảng 1 USD mỗi shop. Không có hạn mức theo tháng: hệ thống chỉ ghi lại token và chi phí của từng việc, hiện ở thẻ Hiệu quả. Để tránh lạm dụng, mỗi shop được gọi AI nội dung tối đa 60 lần mỗi giờ. Đổi model ở **Quản trị → Cài đặt hệ thống** (model chính cho lộ trình và kịch bản, model nhanh cho kiểm tra và hỏi nhanh). Gửi nhắc qua Telegram và Messenger không mất phí. Resend miễn phí 3.000 email mỗi tháng nhưng tối đa 100 email mỗi ngày; gói Pro 20 USD/tháng cho 50.000 email (theo resend.com, 12/2026).

## 10. Quay & dựng video tự động

Trong mỗi video của mục **Nội dung** (thẻ Lịch hoặc Kho content), bấm **🎬 Quay & dựng video**. Màn này có ba phần:

1. **Footage theo cảnh:**
   - mỗi cảnh của kịch bản hiện lời thoại chữ to, kèm gợi ý quay;
   - bấm **📷 Quay** (trên điện thoại mở thẳng camera) hoặc **Chọn video**;
   - mỗi cảnh quay một hoặc vài lần; nói vấp cứ nói lại, AI tự chọn đoạn tốt nhất;
   - **Cảnh phụ** (cận sản phẩm, thao tác…) không bắt buộc: AI chèn xen vào lúc đang nói.
   - File lớn được tải lên từng phần 8 MB. Mất mạng thì tự thử lại. Nếu lỡ đóng trang, bấm **Tải tiếp** và chọn lại đúng file.
2. **Dựng video:**
   - chọn nhạc nền: không nhạc, nhẹ nhàng, sôi động, hoặc tải nhạc của shop lên (shop tự chịu trách nhiệm bản quyền);
   - bật hoặc tắt phụ đề;
   - bấm **Dựng video bằng AI**. AI nghe lời thoại, chọn take tốt nhất, cắt khoảng lặng và chỗ vấp, chèn cảnh phụ, rồi thêm phụ đề chạy theo lời nói, chữ mở đầu, chữ kết, nhạc tự nhỏ khi có người nói và âm lượng chuẩn. Sau đó AI tự xem bản nháp và sửa lỗi một vòng trước khi xuất.
   - Thường mất 4–10 phút. Có thể đóng cửa sổ: xong sẽ có thông báo ở những nơi nhận đã bật loại **Video dựng xong**.
3. **Kết quả:**
   - xem video, **Tải video** (MP4 1080×1920, đúng chuẩn TikTok, Reels, Shorts), tải ảnh bìa, chép caption;
   - **Nhờ AI sửa** bằng lời, ví dụ "bỏ cảnh 3, chữ mở đầu đổi thành…" (khoảng 1 phút, tính 1 lượt);
   - hoặc **Tự sửa chữ trên video** (sửa phụ đề, chữ mở đầu và kết, bỏ đoạn, chỉnh âm lượng nhạc), không tốn lượt AI;
   - các bản trước vẫn được giữ để xem lại.

**Hạn mức:** mỗi shop có số lượt AI dựng mỗi tháng (mặc định 20, quản trị viên đổi được ở **Cài đặt hệ thống → Dựng video**). Lượt lỗi hoặc đã huỷ không bị tính. Mỗi shop lưu tối đa 30 GB footage, và mỗi file tối đa 2 GB.

**Vận hành (quản trị viên):**
- Việc dựng chạy trong container `video-worker`, giới hạn 6 CPU và 6 GB RAM để không ảnh hưởng app trả lời khách. Mỗi lần dựng một video; video khác xếp hàng.
- Footage và video thành phẩm nằm trong volume `media`. Xoá một video khỏi lịch thì file của nó cũng bị xoá.
- Model nghe giọng nói (Whisper, 1,6 GB) nằm trong volume `halocom_whisper_models`. Lần đầu cài trên máy mới, tạo volume bằng `docker volume create halocom_whisper_models`; worker tự tải model khi khởi động.
- Chọn model AI cho từng bước ở **Cài đặt hệ thống → Dựng video**. Mặc định: Opus lên bản dựng, Haiku xem hình, Sonnet kiểm tra. Nút **Kiểm tra** cho biết máy dựng có đang nhận việc không.
