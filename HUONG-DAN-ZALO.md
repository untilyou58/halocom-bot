# Kết nối Zalo Official Account

Halocom AI dùng **một app Zalo của nền tảng** cho mọi shop, giống cách làm với Facebook. Quản trị viên tạo và cấu hình app một lần. Sau đó mỗi shop bấm **Kênh kết nối → Kết nối Zalo OA**, đăng nhập bằng tài khoản quản trị OA và bấm "Cho phép". Từ lúc đó AI trả lời tin nhắn gửi tới OA của shop.

Tài liệu gốc của Zalo: <https://developers.zalo.me/docs/official-account> (bản đọc được: <https://docs.zaloplatforms.com/docs/OA/>).

## 1. Cách hoạt động

```
Shop bấm "Kết nối Zalo OA"
  → oauth.zaloapp.com/v4/oa/permission (app_id, redirect_uri, code_challenge PKCE, state)
  → quản trị OA chọn OA, bấm Cho phép
  → Zalo quay về https://<tên-miền>/oauth/zalo/callback?code=…&oa_id=…&state=…
  → máy chủ đổi code lấy access token (25 giờ) + refresh token (3 tháng, chỉ dùng 1 lần)
  → lưu vào bảng channels (kind = 'zalo', external_id = OA ID)

Khách nhắn OA → Zalo POST https://<tên-miền>/webhooks/zalo (có chữ ký X-ZEvent-Signature)
  → máy chủ trả 200 ngay, xử lý nền: gộp tin, AI trả lời, gửi lại bằng API tin tư vấn
```

Máy chủ tự gia hạn token mỗi khi còn dưới 2 giờ (vòng kiểm tra 10 phút một lần). Nhờ vậy refresh token không bao giờ hết hạn 3 tháng, kể cả với shop ít khách. Nếu Zalo từ chối gia hạn (OA thu hồi quyền, hoặc quá 3 tháng máy chủ tắt), OA hiện **"Cần kết nối lại"** ở trang Kênh, và shop chỉ cần bấm "Kết nối lại".

## 2. Điều kiện trước khi làm

- Máy chủ có **tên miền https cố định** (`PUBLIC_URL` trong `.env`). Zalo không xác thực các domain ngrok, localtunnel, localhost.run hay serveo.
- Có một **tài khoản Zalo** làm quản trị app, và một **OA của nền tảng** để liên kết với app. OA của shop không cần liên kết với app; shop chỉ cấp quyền qua nút "Kết nối Zalo OA".
- **OA của shop phải dùng gói Tăng trưởng hoặc Toàn diện** thì phần mềm mới gửi được tin trả lời. Gói Cơ bản và Tiêu chuẩn không có Open API: Halocom vẫn nhận được tin, nhưng Zalo từ chối gửi (lỗi `-224`) và cũng không cho lấy tên, ảnh khách. Giá theo [bảng giá OA](https://zalo.solutions/oa/pricing) (áp dụng từ 01/06/2026, đã gồm VAT): Tăng trưởng 2.500.000đ/năm, Toàn diện 6.000.000đ/năm.
- Một số tính năng cần OA đã xác thực (lỗi `-221`).

## 3. Tạo và cấu hình app trên developers.zalo.me

Mọi địa chỉ cần dán đều có sẵn ở **Quản trị → Cài đặt hệ thống → tab Zalo**, kèm nút "Sao chép".

1. **Tạo app**: developers.zalo.me → *Thêm ứng dụng mới*. Ghi lại **ID ứng dụng** và **Khóa bí mật** (tab *Cài đặt*).
2. **Liên kết OA**: *Official Account → Liên kết OA*, chọn OA của nền tảng.
3. **Xác thực domain**: *Quản lý ứng dụng → Xác thực domain* → nhập `https://<tên-miền>/` → chọn *Thẻ meta* hoặc *Tải tệp HTML*.
   - Dán mã Zalo đưa vào ô **Mã xác thực domain** ở tab Zalo rồi bấm Lưu. Có thể dán mã, cả thẻ `<meta …>`, hoặc tên file `zalo_verifier….html`.
   - Máy chủ tự trả về file `https://<tên-miền>/zalo_verifier<mã>.html` và chèn thẻ meta vào trang chủ, nên không cần tải file lên đâu cả.
   - Quay lại Zalo, bấm *Xác thực*. Không xoá mã sau khi xác thực xong, vì Zalo có thể kiểm tra lại.
4. **Callback và quyền**: *Official Account → Thiết lập chung*:
   - **Official Account Callback Url**: `https://<tên-miền>/oauth/zalo/callback`
   - Chọn các quyền ở mục 4 bên dưới.
5. **Webhook**: *Webhook*:
   - **Webhook URL**: `https://<tên-miền>/webhooks/zalo`
   - Bật các sự kiện ở mục 5 bên dưới.
   - **Không** bật "Lọc cú pháp". Nếu bật, Zalo chỉ gửi những tin bắt đầu bằng `#`.
   - Chép **OA Secret Key** trên trang này vào ô **OA Secret Key** ở tab Zalo. Webhook luôn trả 200 để Zalo lưu được URL, nhưng thiếu khoá này thì máy chủ bỏ qua mọi sự kiện.
6. **Đăng ký API**: *Đăng ký sử dụng API → Official Account API*. Nếu thiếu bước này, Zalo trả lỗi `-212`.
7. **Kích hoạt app**: chuyển trạng thái từ *Chưa kích hoạt* sang **Đang hoạt động**. Nếu chưa kích hoạt, Zalo trả lỗi `-209`.
8. Ở tab Zalo, nhập **App ID**, **Khóa bí mật của ứng dụng** và **OA Secret Key**, bấm **Lưu** rồi **Kiểm tra**.
9. Vào một shop thử: *Kênh kết nối → Kết nối Zalo OA*. Nhắn thử vào OA, rồi bấm *Kiểm tra* lần nữa. Dòng "Webhook gần nhất … hợp lệ" nghĩa là chữ ký đúng.

Các key cũng có thể đặt trong `.env`: `ZALO_APP_ID`, `ZALO_APP_SECRET`, `ZALO_OA_SECRET_KEY`, `ZALO_SITE_VERIFICATION`. Giá trị đặt trong trang quản trị sẽ thay cho `.env` và có hiệu lực ngay.

## 4. Quyền cần cấp (Official Account → Thiết lập chung)

| Nhóm quyền trên Zalo | Dùng để |
|---|---|
| Quyền gửi tin và thông báo qua OA | Gửi tin tư vấn: AI trả lời, nhân viên trả lời từ Halocom, tin nhắn lại khách im lặng |
| Quyền quản lý tin nhắn người dùng | Đọc hội thoại, nhận tin nhắn |
| Quyền quản lý thông tin người dùng | Lấy tên hiển thị, ảnh đại diện, trạng thái quan tâm và thông tin khách đã chia sẻ (`/v3.0/oa/user/detail`) |
| Quyền quản lý thông tin OA | Lấy tên và ảnh OA khi kết nối (`/v2.0/oa/getoa`) |
| Quyền nhận sự kiện quản lý tin nhắn | Webhook tin nhắn của khách và tin OA gửi đi |
| Quyền nhận sự kiện quản lý người dùng | Webhook quan tâm / bỏ quan tâm, khách chia sẻ thông tin |

Không cần các quyền bài viết, quảng cáo, cửa hàng hay gọi thoại. Nếu sau này thêm quyền, các shop đã kết nối phải bấm "Kết nối lại" để cấp quyền mới.

## 5. Sự kiện webhook cần bật và cách máy chủ xử lý

| Sự kiện | Máy chủ làm gì |
|---|---|
| `user_send_text` | Lưu tin, đợi khách gõ xong (`REPLY_WAIT_SECONDS`), AI trả lời gộp một lần |
| `user_send_link`, `user_send_location` | Đổi thành chữ (đường link, toạ độ) rồi trả lời như tin chữ |
| `user_send_image`, `user_send_file`, `user_send_audio`, `user_send_video`, `user_send_business_card` | Nếu có chú thích thì trả lời theo chú thích; nếu không thì nhắn "mình nhắn chữ giúp em nha" |
| `user_send_sticker`, `user_send_gif` | Bỏ qua, không trả lời |
| `oa_send_text`, `oa_send_image`, … | Nếu có `sender.admin_id` (nhân viên gõ trong Zalo OA): ghi lại và **tạm dừng AI** với khách đó. Tin do API gửi (chính AI) thì bỏ qua |
| `follow`, `unfollow` | Cập nhật trạng thái quan tâm trong `zalo_users`; khi quan tâm thì lấy hồ sơ |
| `user_submit_info` | Lưu thông tin khách điền. Có số điện thoại thì tạo **khách tiềm năng** ("Chia sẻ thông tin qua Zalo OA") |
| `user_seen_message`, `user_received_message` | Không cần bật |
| `anonymous_send_*` | Ghi log, để nhân viên trả lời trong Zalo OA (chưa hỗ trợ khách ẩn danh) |

Kiểm tra chữ ký: `X-ZEvent-Signature = "mac=" + sha256_hex(app_id + body + timestamp + OA Secret Key)`. Trong đó `body` là chuỗi JSON thô, và `app_id`, `timestamp` lấy từ chính payload. Tài liệu Zalo không nói rõ cách mã hoá (hex) và tiền tố `mac=`. Máy chủ nhận cả hai dạng (có hoặc không có `mac=`, chữ hoa hay chữ thường). Nếu webhook thật vẫn bị từ chối, log sẽ có dòng `Zalo webhook rejected: bad or missing signature`, và tab Zalo hiện "sai chữ ký".

## 6. Thông tin người dùng được lưu

Bảng `zalo_users` (khoá là OA ID + user ID, vì mỗi OA thấy một user ID khác nhau) có các cột: `display_name`, `avatar`, `user_id_by_app`, `is_follower`, `followed_at`/`unfollowed_at`, `shared_info` (họ tên, số điện thoại, địa chỉ… khách tự chia sẻ), `last_message_at`. Hồ sơ được lấy lại sau 7 ngày. Tên hiển thị cũng được ghi vào hội thoại, nên mục Hội thoại hiện đúng tên khách.

Muốn xin số điện thoại khách, OA gửi mẫu "Yêu cầu chia sẻ thông tin". Khi khách đồng ý, sự kiện `user_submit_info` về máy chủ và tạo khách tiềm năng như trên.

## 7. Giới hạn của Zalo cần biết

- **Cửa sổ nhắn tin**: OA chỉ gửi được tin tư vấn cho người đã tương tác với OA trong **7 ngày**. Tin trong **48 giờ** sau lần tương tác cuối thì miễn phí, sau đó tính phí. Tin nhắn lại khách im lặng (`followup.rs`) chỉ gửi trong 23 giờ sau tin cuối của khách, nên luôn nằm trong khoảng miễn phí.
- Mỗi tin tối đa **2.000 ký tự**. AI tách đoạn thành nhiều tin, mỗi tin tối đa 1.900 ký tự.
- Zalo **không có API "đang gõ" hay "đã xem"** cho app. Máy chủ chỉ chờ một quãng ngắn như người gõ trước mỗi tin.
- Giới hạn gọi API: 4.000 lần/phút cho mỗi app. Vượt quá thì Zalo trả lỗi `-32`. Giới hạn theo OA tuỳ gói dịch vụ.
- Webhook phải trả 200 trong 2 giây. Zalo chỉ gửi lại khi không kết nối được (sau khoảng 30 giây, 5 phút, 15 phút, 30 phút, 1 giờ). Lỗi kéo dài thì Zalo tắt webhook, và phải xin lại quyền sự kiện trong phần cài đặt app.
- Mỗi OA chỉ cấp quyền được cho một số app nhất định, tuỳ gói OA.

## 8. Lỗi thường gặp

| Mã lỗi | Ý nghĩa | Cách xử lý |
|---|---|---|
| `-14002` Invalid app id | App ID hoặc Khóa bí mật sai | Sửa ở tab Zalo. Các OA bị đánh dấu "Cần kết nối lại" do lỗi này sẽ tự được thử lại khi lưu key mới |
| `-216`, `-220`, `-124` | Access token hết hạn hoặc bị thu hồi | Máy chủ tự gia hạn. Nếu không được, shop bấm "Kết nối lại" |
| `-224` | Gói OA không cho dùng API (gửi tin, lấy thông tin khách) | Nâng OA của shop lên gói Tăng trưởng hoặc Toàn diện. Trang Kênh kết nối → Zalo hiện cảnh báo, AI tạm ngừng soạn câu trả lời và thử lại sau 10 phút |
| `-209` | App chưa kích hoạt | Chuyển app sang "Đang hoạt động" |
| `-212` | App chưa đăng ký API | Đăng ký sử dụng API → Official Account API |
| `-223` | OA chưa cấp quyền API này cho app | Bổ sung quyền ở mục 4, rồi shop kết nối lại |
| `-213` | Người nhận chưa quan tâm OA | |
| `-230`, `-232` | Người nhận không tương tác trong 7 ngày | Không gửi được, đợi khách nhắn lại |
| `-211`, `-218` | Hết hạn mức gửi tin | Kiểm tra gói OA |
| `-32` | Vượt giới hạn gọi API | Tự hết sau 1 phút |

Khi kết nối thất bại, shop được đưa về trang Kênh kèm lời nhắn. Log máy chủ có dòng `Zalo callback: …` ghi lý do cụ thể.

## 9. Những điểm cần kiểm chứng với app thật

Tài liệu Zalo không ghi rõ các điểm dưới đây. Code đã xử lý mềm cho từng điểm, nhưng nên kiểm tra khi chạy lần đầu với app thật:

1. Định dạng chữ ký webhook (hex, có hoặc không có `mac=`), và khoá ký là **OA Secret Key** ở trang Webhook, không phải Khóa bí mật của app.
2. Zalo trả lại `state` trong callback. Nếu không có `state` mà chỉ có đúng một lượt kết nối đang chờ, máy chủ vẫn dùng lượt đó. Mã code không dùng được nếu thiếu PKCE verifier, nên cách này vẫn an toàn.
3. Tên thẻ meta xác thực domain là `zalo-platform-site-verification`, và nội dung file `zalo_verifier<mã>.html`. Nếu Zalo báo không tìm thấy, mở thử địa chỉ file trong trình duyệt và so với file Zalo cho tải về.
