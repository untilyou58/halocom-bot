# Máy dựng video tự động (video-worker)

Chương trình chạy nền, tự dựng video ngắn (TikTok/Reels) từ các đoạn shop quay bằng điện thoại.
Web app tạo việc trong bảng `video_jobs`; máy dựng lấy từng việc, làm xong thì ghi bản dựng vào
`video_renders` và file video vào thư mục media dùng chung. Máy dựng không gửi thông báo, web app lo việc đó.

## Nó làm gì

Một việc "dựng" (`edit`) đi qua 7 bước, đúng tên bước ghi trong `video_jobs.stage`:

| Bước | Việc |
|---|---|
| `prepare` | Đọc thông tin từng file (ffprobe), đưa về khổ dọc 1080x1920, 30 khung/giây. Clip dọc được cắt cho đầy khung; clip ngang hoặc vuông được đặt giữa một nền mờ. Video HDR được đổi về màu thường. Clip không có tiếng được thêm khoảng lặng. File hỏng được đánh dấu `failed` và bỏ qua. |
| `listen` | Nghe lời nói (Whisper `large-v3-turbo`, chạy CPU, có lọc khoảng lặng), ra từng chữ kèm mốc thời gian. |
| `look` | Lấy 1 khung/giây, AI (Haiku) chấm độ nét, độ rung, ánh sáng, bố cục và chọn khung làm ảnh bìa. |
| `edit` | AI (Opus) chọn take tốt nhất cho mỗi cảnh, cắt bỏ chỗ vấp, chèn b-roll, đặt zoom, viết phụ đề đúng chính tả. Nếu AI trả về bản dựng sai, nhờ sửa một lần; vẫn sai thì dùng bản dựng tự động (không AI). |
| `draft` | Xuất bản nháp 540x960. |
| `check` | AI (Sonnet) xem 12 khung của bản nháp và chấm theo danh sách kiểm tra. Nếu có lỗi cụ thể, AI dựng sửa một lần. |
| `final` | Xuất bản cuối 1080x1920, H.264, 9 Mbps, âm thanh chuẩn -14 LUFS, kèm ảnh bìa JPEG. |

- `revise`: AI sửa bản dựng gần nhất theo góp ý của shop (`options.feedback`), rồi xuất bản cuối. Không nghe/xem lại (dùng kết quả đã lưu), không làm bản nháp.
- `render`: xuất lại theo bản dựng shop chỉnh tay (`options.edl`). Không gọi AI.
- Tuỳ chọn `music`: `none`, `calm` (nhạc nhẹ ~85 BPM), `upbeat` (nhạc vui ~118 BPM, có trống) hoặc mã một file nhạc shop tải lên. Mặc định của việc `edit` là `calm`. `captions`: `true`/`false` (mặc định `true`; tắt thì vẫn có chữ mở đầu và chữ màn kết). Với `revise`/`render`, nếu không gửi thì dùng lại tuỳ chọn của bản trước.
- Không có kịch bản (`script` rỗng): AI tự sắp xếp các clip và chọn phần nói hay nhất.
- Từ chối nếu tổng footage dài hơn 30 phút. Video ra không bao giờ dài quá 90 giây (cộng 2 giây màn kết).
- Mỗi lần gọi Claude được ghi vào `ai_usage` (`feature = 'video'`, `turn_id` = mã việc). Số đo từng bước (thời gian, CPU, RAM, tiền AI, tiền máy ước tính) nằm trong `video_jobs.metrics`.
- Việc bị huỷ (web app đặt `status = 'cancelled'`) dừng trong vài giây, các tiến trình ffmpeg/Whisper bị tắt.
- Việc "chết" giữa chừng (không báo nhịp tim 5 phút) được trả về hàng đợi một lần, lần thứ hai thì báo lỗi.

## Thư mục

- File shop tải lên: `{MEDIA_DIR}/{tenant}/{item}/clips/{clip}.{ext}`
- Bản dựng: `{MEDIA_DIR}/{tenant}/{item}/renders/{render}.mp4` và `.jpg` (ghi file tạm rồi đổi tên)
- Bộ nhớ đệm của máy dựng: `{MEDIA_DIR}/work/{item}/` (file đã chuẩn hoá, lời nói, khung hình, điểm hình). Việc sau dùng lại, nên `revise` và `render` nhanh. Thư mục không dùng 7 ngày thì tự xoá.

## Biến môi trường

| Biến | Mặc định | Ý nghĩa |
|---|---|---|
| `DATABASE_URL` | (bắt buộc) | Postgres của app |
| `MEDIA_DIR` | `/media` | Thư mục media dùng chung với web app |
| `ANTHROPIC_API_KEY` | | Key Claude. Bảng `platform_settings` (khoá `anthropic_api_key`) được ưu tiên hơn |
| `SECRETS_ENV_FILE` | | Tuỳ chọn: đường dẫn file dạng `.env` để đọc `ANTHROPIC_API_KEY` (mount chỉ đọc) |
| `VIDEO_EDIT_MODEL` | `claude-opus-5-5` | Model dựng (bảng `platform_settings`: `video_edit_model`) |
| `VIDEO_LOOK_MODEL` | `claude-haiku-5-5` | Model chấm hình (`video_look_model`) |
| `VIDEO_CHECK_MODEL` | `claude-sonnet-5-5` | Model kiểm tra bản nháp (`video_check_model`) |
| `VIDEO_NO_AI` | `0` | `1`: không gọi Claude, dùng bản dựng tự động (để thử nghiệm) |
| `WORKER_THREADS` | số CPU | Số luồng cho ffmpeg và Whisper |
| `FINAL_PRESET` | `medium` | Preset x264 bản cuối (`veryfast` nhanh gấp đôi, hình kém hơn chút) |
| `WHISPER_CACHE` | `/models` | Thư mục chứa model Whisper (khoảng 1,6 GB, tự tải lần đầu) |
| `WHISPER_MODEL` | `large-v3-turbo` | Model nghe |
| `LOG_LEVEL` | `INFO` | |

Cài đặt trong `platform_settings` được đọc lại ở mỗi việc, không cần khởi động lại.

## Chạy

```bash
docker build -t halocom-video-worker video-worker
docker run -d --name video-worker \
  -e DATABASE_URL=postgresql://... -e ANTHROPIC_API_KEY=... \
  -v <thư mục media dùng chung>:/media -v video_models:/models \
  halocom-video-worker
```

Mỗi máy dựng làm một việc một lúc. Muốn nhanh hơn thì chạy thêm máy dựng (nhiều máy dựng lấy việc an toàn nhờ `FOR UPDATE SKIP LOCKED`; hai việc của cùng một video thì chờ nhau).

## Cần bao nhiêu tài nguyên

- RAM: khoảng 2,5 GB lúc nghe lời nói (Whisper), 2 GB lúc xuất bản cuối. Nên cấp 4 GB.
- CPU: 8 vCPU là hợp lý. Một video từ 5 phút footage tốn khoảng 25–30 phút CPU (chuẩn hoá ~8 phút, nghe ~8 phút, xuất ~5 phút); footage 4K HEVC 60 khung/giây tốn hơn nhiều ở bước chuẩn hoá.
- Đĩa: thư mục `work` cỡ 1,5 lần dung lượng footage (giữ 7 ngày), cộng 1,6 GB model.
- Tiền AI: khoảng 0,2–0,4 USD cho một lần dựng (Opus + Haiku + Sonnet), sửa theo góp ý khoảng 0,1–0,2 USD, xuất lại theo bản chỉnh tay thì 0.

## Kiểm thử

```bash
# test hàm thuần (EDL, timeline, phụ đề, bộ lọc chuẩn hoá) — chạy trong Docker
docker build -t halocom-video-worker:dev video-worker
MSYS_NO_PATHCONV=1 docker run --rm halocom-video-worker:dev python -m pytest -q -p no:cacheprovider /app/tests/test_units.py

# test đầu-cuối: Postgres riêng, footage giả có giọng đọc thật (edge-tts), chạy dựng/sửa/xuất lại/huỷ/lỗi
video-worker/tests/e2e_worker.sh              # không gọi Claude
E2E_AI=1 video-worker/tests/e2e_worker.sh     # gọi Claude thật (khoảng 0,5 USD), key đọc từ ../.env
```

Test đầu-cuối dùng container `videoworker-test-db` và mạng riêng, không mở cổng ra máy, tự dọn khi xong
(`KEEP=1` để giữ lại, `E2E_OUT=<thư mục>` để chép video ra xem). Nếu có volume `videolab_cache` thì dùng model
Whisper trong đó (chỉ đọc) cho khỏi tải lại.
