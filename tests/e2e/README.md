# Kiểm thử đầu cuối: lịch nội dung và nhắc lịch

Chạy trên một stack riêng (DB riêng, cổng 8799). Server giả `mock` đóng vai Facebook Graph API, Telegram Bot API và Resend, nên không gửi tin thật. Stack chính không bị ảnh hưởng.

```bash
# 1. build bản debug vào volume pancake_target (giống lệnh cargo trong CLAUDE.md, thay `cargo test` bằng `cargo build`)
# 2. bật stack test
cd tests/e2e && docker compose up -d
# 3. chạy kiểm thử (đọc ADMIN_TOKEN và FB_APP_SECRET từ .env; bỏ --no-ai để gọi Claude thật, khoảng 0,15 USD)
python e2e.py ../../.env --no-ai
# 4. dọn dẹp
docker compose down -v
```

`ui_check.py` bấm thử giao diện bằng Playwright, chạy trong một container cùng mạng `halocom-test_default`, với tham số là tên đăng nhập do `e2e.py` tạo.

`settings_check.py` kiểm tra trang **Cài đặt hệ thống** của quản trị viên, gồm 32 bước. Lệnh chạy: `python settings_check.py ../../.env`. Script kiểm tra những điều sau:
- người chưa đăng nhập và tài khoản shop không xem hay sửa được key;
- API không bao giờ trả key bí mật đầy đủ;
- đổi key có hiệu lực ngay, và có thể quay lại giá trị trong `.env`;
- nút Kiểm tra từng kênh chạy đúng;
- log server không chứa key.

Script gọi Claude thật vài lần, mỗi lần 1 token, tốn không đáng kể.

`notify_video_check.py` gồm 54 bước, kiểm tra hai nhóm việc. Lệnh chạy: `python notify_video_check.py ../../.env`.

Về nơi nhận thông báo:
- nhận qua Trang của shop;
- nhóm Telegram nhiều người cùng nối mà mỗi tin chỉ gửi một lần;
- chọn loại tin cho từng nơi nhận;
- nhóm được nâng cấp thành supergroup, bot bị xoá khỏi nhóm.

Về phía web của tính năng dựng video:
- tải lên chia nhỏ và tải tiếp được;
- link media có chữ ký và hỗ trợ tua (range);
- hàng đợi, hạn mức, huỷ;
- thông báo "đã dựng xong";
- xoá file khi xoá video.

Trong bước này, worker được giả lập bằng SQL. Worker thật có bộ kiểm thử riêng ở `video-worker/tests/`. Service `worker` trong `docker-compose.yml` của thư mục này chạy worker thật trên cùng stack.
