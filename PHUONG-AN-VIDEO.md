# Phương án: Tính năng làm video content tự động

> Bản nháp để tính toán và bàn bạc, chưa phải bản chốt. Giá cả lấy từ trang của các hãng vào tháng 12/2026. Giá thay đổi thường xuyên, trước khi ký hợp đồng hay nạp tiền nhớ kiểm tra lại.

---

## 1. Tóm tắt trong một phút

Mình muốn hệ thống làm được ba việc:

1. **AI lên content**: nghĩ ý tưởng, viết kịch bản, xếp lịch đăng. AI tự gợi ý hoặc làm theo yêu cầu của shop.
2. **Shop quay theo kịch bản**: hệ thống đưa danh sách từng cảnh cần quay, kèm lời thoại, góc máy và ghi chú.
3. **Ném footage vào là có video**: hệ thống tự chọn đoạn tốt, cắt ghép, gắn phụ đề, thêm hiệu ứng, nhạc và chuyển cảnh. Video ra phải đúng kịch bản, chất lượng đủ đăng Facebook, TikTok và YouTube.

**Điểm quan trọng nhất của phương án:** vì chính hệ thống viết kịch bản trước khi shop đi quay, nó biết từng cảnh cần gì. Việc dựng vì thế không phải là "AI đoán xem footage này nên cắt thế nào" mà là "**ghép footage vào đúng chỗ trong kịch bản đã có**". Bài toán này dễ làm ra chất lượng ổn định hơn nhiều, và cũng là điểm khác biệt so với các công cụ đang có trên thị trường.

**Đề xuất ngắn gọn:**
- Claude (đang dùng sẵn) lo phần viết kịch bản, quyết định cách dựng và tự kiểm tra lại video.
- ElevenLabs Scribe chuyển giọng nói tiếng Việt thành chữ, có mốc thời gian chính xác đến từng từ.
- Remotion render video (dựng bằng code, hiệu ứng đẹp, kiểm soát hoàn toàn). Shotstack là phương án dự phòng.
- Higgsfield tạo thêm cảnh phụ (b-roll) bằng AI khi shop thiếu cảnh. Đây là phần làm sau.
- Chi phí biến đổi ước tính **khoảng 1–2 USD cho một video 30–60 giây** (25–50 nghìn đồng), chưa tính cảnh tạo bằng AI.

---

## 2. Đã xem gì trên thị trường

### AutoClip (github.com/zhouxiaoka/autoclip)

- **Làm gì:** nhận một video dài (livestream, phỏng vấn, podcast), AI tự tìm các đoạn hay rồi cắt thành nhiều clip ngắn, gắn phụ đề, làm ảnh bìa.
- **Cách làm:** chuyển giọng nói thành chữ → AI đọc transcript, tìm dàn ý → chọn mốc thời gian → chấm điểm → đặt tiêu đề → dùng ffmpeg cắt.
- **Công nghệ:** Python, FastAPI, Celery + Redis, React. Giấy phép MIT (dùng thương mại thoải mái). Khoảng 21 nghìn sao, một người duy trì.
- **Không làm:** không theo kịch bản của người dùng, không có nhạc nền, không chèn b-roll, không có chuyển cảnh thật sự.
- **Học được gì:** cách chia pipeline thành từng bước rõ ràng và cách để AI trả về mốc thời gian dạng JSON. Phần dựng theo kịch bản thì phải tự làm.

### Higgsfield (higgsfield.ai)

- **Làm gì:** **tạo video mới** bằng AI từ ảnh và câu mô tả. Có hơn 35 model (Kling, Seedance, Wan, MiniMax…) cùng vài model riêng. Có thể "biến đổi" footage có sẵn: đổi phong cách, đổi nhân vật, chuyển chuyển động từ video này sang ảnh khác.
- **Không làm:** không cắt ghép, không gắn phụ đề, không dựng timeline, không trộn nhạc. Nó không phải công cụ dựng video.
- **API:** có API công khai, chạy kiểu gửi yêu cầu rồi chờ kết quả, có webhook báo khi xong. Chỉ tính tiền khi tạo thành công.
- **Giá tham khảo (API):** từ khoảng 0.025 USD/giây (MiniMax H3 Lite) đến khoảng 0.2 USD/giây (Cinema Studio). Một clip 5 giây tốn khoảng 0.15–1 USD.
- **Giới hạn:** mỗi clip thường tối đa 15–30 giây, độ phân giải 720p–1080p (một vài model lên 4K).
- **Dùng vào đâu:** **lấp cảnh thiếu**. Ví dụ shop có ảnh sản phẩm nhưng chưa quay cảnh cận sản phẩm xoay 360 độ, thì Higgsfield tạo cảnh đó từ ảnh.

### Các công cụ khác (Opus Clip, Submagic, Captions/Mirage, Descript)

- **Opus Clip:** mạnh ở việc tìm đoạn hay trong video dài. Giống AutoClip nhưng là sản phẩm thương mại.
- **Submagic:** mạnh ở phụ đề động, có cắt khoảng lặng, b-roll, zoom, và có API.
- **Descript:** sửa video bằng cách sửa chữ trong transcript. Hay nhưng thiên về dùng tay.
- **Không công cụ nào làm được** trọn vòng "lên kịch bản → hướng dẫn quay → dựng theo kịch bản → đăng" cho shop Việt Nam. Đó là khoảng trống mình nhắm tới.

---

## 3. Luồng sản phẩm (nhìn từ phía shop)

```
┌──────────────┐   ┌──────────────┐   ┌──────────────┐   ┌──────────────┐   ┌──────────────┐
│ 1. LÊN       │ → │ 2. ĐI QUAY   │ → │ 3. HỆ THỐNG  │ → │ 4. XEM &     │ → │ 5. ĐĂNG      │
│ CONTENT      │   │              │   │ TỰ DỰNG      │   │ CHỈNH NHẸ    │   │              │
│ ý tưởng,     │   │ theo từng    │   │ chọn take,   │   │ đổi take,    │   │ FB Reels,    │
│ kịch bản,    │   │ cảnh, có     │   │ cắt, phụ đề, │   │ đổi nhạc,    │   │ TikTok,      │
│ lịch đăng    │   │ teleprompter │   │ hiệu ứng     │   │ duyệt        │   │ YouTube      │
└──────────────┘   └──────────────┘   └──────────────┘   └──────────────┘   └──────────────┘
```

### Bước 1: Lên content

- **AI tự gợi ý:** dựa trên sản phẩm trong kho tri thức của shop, mùa vụ, ngày lễ (8/3, 20/10, Black Friday, Tết…) và các mẫu video đang được chuộng.
- **Theo yêu cầu:** shop gõ "làm cho chị 3 video giới thiệu son mới, kiểu review chân thật", AI viết theo.
- **Mỗi kịch bản gồm:**
  - Câu hook trong 3 giây đầu (quyết định người xem có lướt qua hay không).
  - Thân bài và lời kêu gọi hành động (CTA).
  - **Danh sách cảnh (shot list).** Mỗi cảnh có: mã cảnh, loại cảnh (nói trước camera / cận sản phẩm / cảnh phụ), lời thoại, thời lượng, hướng dẫn quay ("quay dọc, đứng gần cửa sổ, cầm son ngang mặt").
  - Gợi ý caption khi đăng và hashtag.
- **Lịch đăng:** xem theo tuần hoặc tháng, kéo thả đổi ngày, mỗi bài có trạng thái (ý tưởng → đã duyệt kịch bản → đã quay → đã dựng → đã đăng).
- **Kịch bản chỉ dùng thông tin có trong kho tri thức của shop** (giá, công dụng). Cách này tránh AI bịa công dụng sản phẩm, vốn dễ vi phạm luật quảng cáo, nhất là với mỹ phẩm và thực phẩm chức năng.

### Bước 2: Đi quay (trang quay trên điện thoại)

Đây là chỗ **quyết định chất lượng nhiều nhất**, dù nghe có vẻ đơn giản.

- Shop mở link trên điện thoại, thấy lần lượt từng cảnh. Lời thoại chạy dạng teleprompter ngay trên màn hình.
- Bấm quay ngay trong trình duyệt, hoặc chọn file có sẵn trong máy để tải lên cho cảnh đó.
- **Mỗi đoạn quay được gắn mã cảnh ngay từ đầu**, nên hệ thống không phải đoán đoạn nào thuộc cảnh nào.
- Mỗi cảnh quay được nhiều lần (nhiều take), hệ thống sẽ tự chọn take tốt nhất.
- **Kiểm tra nhanh ngay sau khi quay** (vài giây): quá tối, bị ngang, quá ngắn, đọc thiếu lời thì báo "quay lại cảnh này nhé" luôn, khỏi đợi đến lúc dựng mới biết.

### Bước 3: Hệ thống tự dựng

1. **Chuẩn hóa footage:** đưa về cùng định dạng, xoay đúng chiều, cân âm lượng.
2. **Nghe:** chuyển lời nói thành chữ, có mốc thời gian từng từ.
3. **Nhìn:** lấy mẫu khung hình để AI đánh giá (rung, mờ, thiếu sáng, sản phẩm có trong khung không, mặt người ở đâu để căn khung).
4. **Chọn take:** so lời nói thật với lời kịch bản. Take nào đúng lời, ít vấp, hình đẹp thì chọn.
5. **Lên bản dựng:** AI xuất ra một "bản dựng" dạng dữ liệu (xem mục 4.3): cắt từ giây nào đến giây nào, phụ đề kiểu gì, zoom chỗ nào, chèn cảnh phụ chỗ nào, nhạc gì, chuyển cảnh gì.
6. **Render bản nháp** độ phân giải thấp cho nhanh.
7. **AI tự xem lại:** đối chiếu bản nháp với checklist (mục 6). Chưa đạt thì tự sửa, tối đa 2–3 vòng.

### Bước 4: Xem và chỉnh nhẹ

- Shop xem bản nháp ngay trên điện thoại.
- Có thể chỉnh nhanh mà không cần biết dựng: đổi take cho một cảnh, đổi kiểu phụ đề, đổi nhạc, sửa chữ phụ đề sai, xóa một đoạn.
- Hoặc nhắn bằng lời như với trợ lý: "đoạn đầu nhanh quá, nhạc sôi động hơn", AI sửa bản dựng. Cách này giống tính năng "Dạy AI" đang có.
- Bấm duyệt thì hệ thống render bản cuối chất lượng cao.

**Kỳ vọng thực tế:** AI làm được khoảng 80–90%, shop chỉnh và duyệt phần còn lại. Đừng hứa "100% tự động, không cần xem". Video đăng lên mang tên shop, nên shop cần là người bấm duyệt cuối.

### Bước 5: Đăng

- **Facebook Reels:** hệ thống đang giữ quyền truy cập Page của shop (dùng cho Messenger), nên đăng Reels qua API là khả thi nhất. Giới hạn 30 bài mỗi Page trong 24 giờ.
- **TikTok:** có API đăng bài (Content Posting API) nhưng app phải qua TikTok kiểm duyệt. Trước khi được duyệt thường chỉ đăng được ở chế độ riêng tư. Trong thời gian chờ thì cho tải video về rồi đăng tay.
- **YouTube Shorts:** đăng qua YouTube Data API. Hạn mức mặc định khá thấp (chỉ vài video mỗi ngày cho cả app) và app cần Google xác minh, nên phải xin tăng hạn mức khi có nhiều shop.
- Lúc nào cũng có nút **"Tải video về"** để shop tự đăng ở bất kỳ đâu.

---

## 4. Kỹ thuật bên trong

### 4.1. Sơ đồ tổng thể

```
                         ┌───────────────────────────────┐
  Shop (web/điện thoại) →│  Halocom app (Rust, đang có)   │
                         │  - đăng nhập, phân quyền shop  │
                         │  - lên content, kịch bản, lịch │
                         │  - hạn mức, tính tiền          │
                         └──────┬─────────────────┬──────┘
                                │ ghi job         │ link upload trực tiếp
                                ▼                 ▼
                         ┌─────────────┐   ┌──────────────────┐
                         │  Postgres   │   │ Kho file (R2/S3) │
                         │  bảng jobs  │   │ footage, video   │
                         └──────┬──────┘   └────────▲─────────┘
                                │ nhận job          │ đọc/ghi
                                ▼                   │
                         ┌──────────────────────────┴──────┐
                         │  video-worker (service mới)      │
                         │  ffmpeg + Remotion + gọi API:    │
                         │  ElevenLabs, Claude, Higgsfield  │
                         └──────────────────────────────────┘
```

- **App Rust hiện tại giữ vai trò điều phối:** giao diện, phân quyền theo shop, kịch bản, lịch, hạn mức. Mọi thứ liên quan đến tenant vẫn đi qua đây như bây giờ.
- **Thêm một service mới tên `video-worker`**, viết bằng Node.js (vì Remotion chạy trên Node; ffmpeg và các SDK đều có sẵn). Worker chỉ lo xử lý nặng: phân tích, dựng, render.
- **Hai bên nói chuyện qua một bảng `jobs` trong Postgres.** Worker lấy việc bằng `FOR UPDATE SKIP LOCKED`, không cần thêm Redis hay hàng đợi riêng. Cách này hợp với quy mô hiện tại.
- **Footage và video lưu ở Cloudflare R2** (tương thích S3): 0.015 USD/GB/tháng, **không mất phí tải xuống**, rất hợp cho video. Điện thoại upload thẳng lên R2 bằng link ký sẵn, không đi qua server Rust (file vài trăm MB sẽ làm nghẽn app chat).
- **Tách máy:** render ngốn CPU. Ban đầu worker có thể chạy chung máy, nhưng phải thiết kế để tách ra máy riêng hoặc chạy trên cloud được, tránh làm chậm chatbot đang phục vụ khách.

### 4.2. Chọn công cụ cho từng việc

| Việc | Chọn | Lý do | Phương án dự phòng |
|---|---|---|---|
| Viết kịch bản, lịch | **Claude Opus 5.5** | Đang dùng sẵn, viết tiếng Việt tốt, đọc được kho tri thức shop | Sonnet 5.5 nếu cần rẻ hơn |
| Giọng nói → chữ (tiếng Việt) | **ElevenLabs Scribe** | Mốc thời gian từng từ, tỉ lệ sai thấp theo số liệu hãng công bố, giá 0.20 USD/giờ âm thanh | Deepgram, Gemini. **Phải tự test** trên footage thật |
| Xem hình, chấm take | **Claude (gửi khung hình)** | Không thêm nhà cung cấp mới | **Gemini**: nhận thẳng cả video, hỏi theo mốc thời gian được. Thử cả hai ở giai đoạn 0 |
| Quyết định cách dựng | **Claude Opus 5.5** | Cần suy luận tốt để khớp kịch bản, footage và hiệu ứng | Không có, đây là lõi |
| Render video | **Remotion** (tự chạy hoặc trên AWS Lambda) | Hiệu ứng, phụ đề động đẹp nhất, kiểm soát 100% | **Shotstack** (0.20–0.30 USD/phút render, ít phải lo hạ tầng) |
| Cắt, chuẩn hóa | **ffmpeg** | Miễn phí, chuẩn công nghiệp | Không cần |
| Cảnh phụ bằng AI | **Higgsfield** (Kling/Seedance/Wan) | Một API cho nhiều model, chỉ trả tiền khi thành công | Gọi trực tiếp API của Kling hoặc Runway |
| Giọng đọc AI (video không lộ mặt) | **ElevenLabs TTS** | Có tiếng Việt, cùng nhà cung cấp với ASR | FPT.AI, Viettel AI |
| Nhạc nền | **Epidemic Sound API** (hoặc kho nhạc có giấy phép tương tự) | Có giấy phép dùng thương mại trên mạng xã hội | Kho nhạc miễn phí bản quyền tự tuyển |
| Lưu file | **Cloudflare R2** | Rẻ, không mất phí tải xuống | AWS S3, hoặc MinIO khi chạy local |

**Vì sao chọn Remotion mà không dùng hẳn Shotstack?** Chất lượng "trend" nằm ở chi tiết: phụ đề nhảy theo từng chữ, zoom nhấn đúng nhịp, sticker và chữ nổi kiểu TikTok. Với Remotion, mỗi hiệu ứng là một component tự viết nên làm được gần như mọi thứ. Shotstack nhanh hơn lúc đầu nhưng bị giới hạn trong bộ hiệu ứng của họ. Vì bản dựng (mục 4.3) là định dạng của mình, sau này đổi qua lại giữa hai bên vẫn được.

**Giấy phép Remotion:** miễn phí cho cá nhân và công ty tối đa 3 người. Đông hơn thì phải mua: gói Automators 0.01 USD/lần render, tối thiểu 100 USD/tháng.

### 4.3. "Bản dựng": trái tim của hệ thống

AI **không trực tiếp render video**. Nó chỉ viết ra một bản dựng dạng JSON theo khuôn mình quy định. Ví dụ rút gọn:

```json
{
  "format": { "width": 1080, "height": 1920, "fps": 30 },
  "music": { "track_id": "upbeat_03", "volume": 0.25, "duck_under_voice": true },
  "caption_style": "karaoke_bold_yellow",
  "segments": [
    {
      "shot_id": "S1", "take_id": "T1-2",
      "in": 1.20, "out": 3.85,
      "effects": [{ "type": "punch_zoom", "at": 2.1, "scale": 1.15 }],
      "overlay_text": { "text": "Son lì mà không khô môi?", "style": "hook_big" }
    },
    {
      "shot_id": "S2", "take_id": "T2-1",
      "in": 0.50, "out": 6.10,
      "broll": [{ "asset": "product_closeup_1", "from": 2.0, "to": 3.5 }],
      "transition_in": "whip_pan"
    }
  ],
  "end_card": { "cta": "Inbox shop để được tư vấn màu", "duration": 2.0 }
}
```

Làm theo cách này có mấy cái lợi:

- **Kiểm tra được bằng code trước khi render:** thiếu cảnh, mốc thời gian vượt độ dài footage, tổng thời lượng quá giới hạn, chữ quá dài đều bắt được ngay, không tốn tiền render.
- **AI chỉ được chọn hiệu ứng trong danh sách có sẵn**, nên không có chuyện tự nghĩ ra hiệu ứng không tồn tại.
- **Shop chỉnh tay = sửa bản dựng**, rồi render lại. Chỉnh bằng lời nói cũng vậy.
- **Thêm hiệu ứng trend mới = thêm một mẫu vào thư viện**, không phải sửa logic.
- **Một bản dựng ra được nhiều khổ:** 9:16 cho TikTok/Reels/Shorts, 1:1 hoặc 4:5 cho bài đăng Facebook, 16:9 cho YouTube thường (tự căn khung theo vị trí mặt người).

### 4.4. Thư viện mẫu (template) và hiệu ứng trend

"Trend" thay đổi theo tuần, nên phải là **dữ liệu**, không được viết cứng trong code:

- **Kiểu phụ đề:** karaoke từng chữ, chữ to ở giữa, chữ có viền, có emoji tự chèn…
- **Hiệu ứng:** zoom nhấn, rung nhẹ, chuyển cảnh lia nhanh, cắt theo nhịp nhạc, đóng băng khung hình kèm chữ…
- **Mẫu cấu trúc video:**
  - "Review chân thật": hook → vấn đề → dùng thử → kết quả → CTA.
  - "Unbox": mở hộp → cận chi tiết → giá → CTA.
  - "Trước/sau": so sánh hai bên.
  - "Top 3 lý do": đánh số, mỗi lý do một cảnh.
  - "Hỏi đáp": hỏi trên màn hình, trả lời bằng cảnh quay.
- **Âm thanh:** tiếng "whoosh" khi chuyển cảnh, tiếng "ting" khi hiện giá… (dùng kho SFX có giấy phép).

Cần **một người** (có thể bán thời gian) theo dõi trend và thêm mẫu mới mỗi tuần. Phần này không tự động hóa hoàn toàn được.

### 4.5. Dữ liệu cần thêm (migration mới)

- `content_plans`: kế hoạch content theo tháng hoặc chiến dịch của shop.
- `content_items`: từng video (ý tưởng, kịch bản, ngày đăng dự kiến, trạng thái).
- `shots`: các cảnh trong kịch bản.
- `takes`: từng lần quay (đường dẫn file, transcript, điểm chất lượng).
- `edits`: các bản dựng (JSON), có lưu lịch sử để quay lại bản trước.
- `renders`: file video đã render (bản nháp và bản cuối).
- `jobs`: hàng đợi việc cho worker.
- `video_usage_monthly`: hạn mức video mỗi tháng của shop, tách khỏi hạn mức tin nhắn chat.

Tất cả đều có `tenant_id` và lọc theo shop như mọi bảng hiện tại.

---

## 5. Chi phí

### 5.1. Chi phí cho một video (30–60 giây thành phẩm)

Giả định: shop quay khoảng 5 phút footage thô (6–8 cảnh, mỗi cảnh 2–3 take), video ra dài khoảng 45 giây, 1 bản nháp, 1–2 vòng AI tự sửa, 1 bản cuối.

| Khoản | Cách tính | Ước tính (USD) |
|---|---|---|
| Viết kịch bản (Claude Opus 5.5) | khoảng 10k token vào, 3k token ra (4 USD/20 USD cho mỗi triệu token) | 0.10 |
| Giọng nói → chữ (Scribe) | 5 phút × 0.20 USD/giờ | 0.02 |
| AI xem khung hình, chấm take | khoảng 60 khung × 1.500 token | 0.20–0.40 |
| AI lên bản dựng | khoảng 30k vào, 5k ra | 0.20 |
| AI tự kiểm tra (2 vòng) | khung hình bản nháp + transcript | 0.20–0.30 |
| Render (nháp + cuối) | Remotion trên Lambda khoảng 0.02–0.03 USD/phút, hoặc Shotstack 0.20–0.30 USD/phút | 0.05–0.50 |
| Lưu trữ | khoảng 1–2 GB, xóa footage thô sau 30–60 ngày | khoảng 0.03 |
| **Cộng (không có cảnh AI)** | | **khoảng 0.8–1.6 USD** |
| Cảnh phụ bằng AI (tùy chọn) | 1–2 clip × 5 giây × 0.05–0.15 USD/giây | +0.25–1.50 |
| Giọng đọc AI (tùy chọn) | 45 giây đọc | +khoảng 0.05–0.10 |

Quy ra tiền Việt (khoảng 26.000 đồng/USD): **khoảng 20–45 nghìn đồng/video** khi không dùng cảnh AI, **khoảng 30–80 nghìn đồng** khi có.

Cách giảm chi phí khi đã chạy ổn:
- Dùng Sonnet 5.5 (rẻ bằng một nửa) cho các bước đơn giản như chấm take.
- Bật prompt caching cho phần hướng dẫn cố định gửi đi gửi lại.
- Giới hạn số vòng tự sửa.

### 5.2. Chi phí cố định hằng tháng

| Khoản | Ước tính |
|---|---|
| Giấy phép Remotion (nếu công ty trên 3 người) | từ 100 USD/tháng |
| Máy chạy worker (8 nhân, nếu tự host) | 40–150 USD/tháng |
| Kho nhạc có giấy phép (API) | Epidemic Sound báo giá riêng theo lượng dùng. **Cần liên hệ** |
| Gói ElevenLabs (nếu muốn có giờ miễn phí kèm theo) | tùy gói, vài chục USD |
| Người cập nhật mẫu trend (bán thời gian) | tùy |

### 5.3. Thử vài kịch bản quy mô

| Quy mô | Video/tháng | Chi phí biến đổi | Cố định | Tổng/tháng (ước) |
|---|---|---|---|---|
| Thử nghiệm: 10 shop × 10 video | 100 | 80–160 USD | 150–300 USD | **khoảng 250–450 USD** |
| Nhỏ: 50 shop × 20 video | 1.000 | 0.8–1.6 nghìn USD | 200–400 USD | **khoảng 1–2 nghìn USD** |
| Vừa: 200 shop × 30 video | 6.000 | 5–10 nghìn USD | 300–600 USD | **khoảng 5.5–10.5 nghìn USD** |

### 5.4. Gợi ý cách tính tiền cho shop

- Bán theo **gói video/tháng** (ví dụ 10, 30, 60 video), tách khỏi gói tin nhắn chat.
- Cảnh tạo bằng AI tính thêm theo "credit" vì chi phí cao và dao động.
- Giá vốn khoảng 30–50 nghìn đồng/video. Nếu bán 100–150 nghìn đồng/video là có lời và còn dư cho rủi ro (shop render lại nhiều lần, quay lại nhiều lần).
- Đặt giới hạn số lần render lại miễn phí cho mỗi video.

---

## 6. Thế nào là "đạt chuẩn": checklist chất lượng

Mỗi video phải qua checklist này trước khi tới tay shop. Phần kỹ thuật kiểm bằng code, phần nội dung do AI tự kiểm.

### 6.1. Kỹ thuật (kiểm bằng code, bắt buộc đạt)

- [ ] Khổ dọc **1080×1920 (9:16)**, 30 khung/giây (hoặc giữ 60 nếu footage gốc là 60).
- [ ] File **MP4, video H.264, âm thanh AAC 48 kHz**. Đây là định dạng an toàn cho cả TikTok, Reels và Shorts.
- [ ] Bitrate đủ cao (khoảng 8–12 Mbps cho 1080p) để không bị vỡ hình khi nền tảng nén lại.
- [ ] Âm lượng chuẩn khoảng **-14 LUFS** (mức phổ biến cho mạng xã hội), lời nói rõ, nhạc tự nhỏ đi khi có người nói.
- [ ] **Chữ và phụ đề nằm trong vùng an toàn:** tránh mép dưới (chỗ caption và nút của app), mép phải (nút thả tim, bình luận) và mép trên. Mỗi nền tảng có khung che khác nhau, mình làm sẵn lớp phủ để kiểm.
- [ ] Thời lượng hợp nền tảng (Shorts tối đa 3 phút, Reels và TikTok nên dưới 60–90 giây cho nội dung bán hàng).
- [ ] Không có khoảng đen, không giật, không lệch tiếng và hình.

### 6.2. Nội dung (AI tự kiểm, có điểm số)

- [ ] **3 giây đầu có hook rõ ràng** (chữ to hoặc câu nói gây tò mò).
- [ ] Đúng thứ tự và đủ ý của kịch bản, không thiếu cảnh quan trọng.
- [ ] Phụ đề khớp lời nói, đúng chính tả tiếng Việt, đúng tên sản phẩm và giá.
- [ ] Phụ đề hay chữ nổi không che mặt người hoặc sản phẩm.
- [ ] Có CTA ở cuối.
- [ ] Nhịp video không lê thê: không có khoảng lặng dài, mỗi cảnh không quá lâu.
- [ ] Thông tin sản phẩm đúng với kho tri thức của shop, không có lời hứa quá đà ("trị dứt điểm", "100% hiệu quả").

### 6.3. Pháp lý và nền tảng

- [ ] **Nhạc có giấy phép thương mại.** Nhạc trend trên TikTok phần lớn **không được dùng** cho video quảng cáo của doanh nghiệp. Chỉ dùng nhạc từ kho có giấy phép. Nếu shop muốn dùng nhạc trend, hướng dẫn họ tự gắn trong app TikTok lúc đăng (từ thư viện nhạc thương mại của TikTok).
- [ ] **Cảnh tạo bằng AI phải được gắn nhãn** theo quy định của TikTok, YouTube và Meta (họ yêu cầu ghi rõ nội dung AI trông như thật). Hệ thống tự bật cờ này khi đăng nếu video có cảnh Higgsfield.
- [ ] Nội dung quảng cáo tuân theo Luật Quảng cáo Việt Nam, đặc biệt với mỹ phẩm, thực phẩm chức năng, thuốc.

---

## 7. Lộ trình

Thời gian ước tính cho 1–2 lập trình viên, chỉ để hình dung.

### Giai đoạn 0: Thử nghiệm và chốt công cụ (khoảng 2 tuần)

Mục tiêu: **trả lời bằng số liệu** trước khi bỏ công làm thật.

- Xin 5 bộ footage thật từ 2–3 shop (có ồn, có giọng miền Nam/Bắc/Trung, quay bằng điện thoại thường).
- Chạy thử 2–3 dịch vụ chuyển giọng nói thành chữ, so độ chính xác tiếng Việt và mốc thời gian.
- So Claude (gửi khung hình) với Gemini (gửi cả video) ở việc chấm take.
- Dựng tay 1 video bằng Remotion theo bản dựng JSON mẫu, xem chất lượng đạt đến đâu.
- Hỏi giá Epidemic Sound hoặc kho nhạc khác.
- **Đầu ra:** bảng so sánh, chi phí thật cho một video, 2–3 video mẫu để cho shop xem thử phản ứng.

### Giai đoạn 1: Lên content và lịch (ĐÃ LÀM, xem mục 11)

- Viết ý tưởng, kịch bản và danh sách cảnh. Dùng kho tri thức và persona đang có.
- Lịch đăng, trạng thái từng bài.
- Rủi ro thấp, dùng lại gần hết những gì đang có. **Shop dùng được ngay** kể cả khi chưa có phần dựng: họ quay theo kịch bản rồi tự dựng bằng CapCut.

### Giai đoạn 2: Trang quay và upload (khoảng 2–3 tuần)

- Trang quay trên điện thoại, teleprompter, quay hoặc tải lên theo từng cảnh.
- Upload thẳng lên R2, chịu được mạng chập chờn (chia nhỏ file, tải tiếp khi rớt mạng).
- Kiểm tra nhanh sau khi quay.

### Giai đoạn 3: Tự dựng bản đầu (khoảng 6–8 tuần, phần khó nhất)

- Service `video-worker`, bảng `jobs`.
- Nghe (ASR), nhìn (chấm khung hình), chọn take, lên bản dựng, render.
- 2 mẫu đầu tiên: **"nói trước camera + cảnh cận sản phẩm"** và **"chỉ sản phẩm + giọng đọc AI"** (cho shop ngại lộ mặt).
- Phụ đề karaoke, cắt khoảng lặng, nhạc nền, khổ 9:16.
- Màn xem trước và chỉnh nhẹ.
- Checklist kỹ thuật tự động.
- Chạy thử kín với 5–10 shop, thu phản hồi.

### Giai đoạn 4: Hoàn thiện và mở rộng (liên tục)

- AI tự xem lại và sửa (vòng kiểm tra chất lượng).
- Thư viện mẫu trend, cập nhật hằng tuần.
- Cảnh phụ bằng AI (Higgsfield).
- Đăng tự động lên Facebook Reels, sau đó TikTok và YouTube khi được duyệt API.
- Xuất nhiều khổ từ một bản dựng.
- Xem số liệu sau khi đăng (lượt xem, giữ chân người xem) để AI rút kinh nghiệm cho kịch bản sau.

---

## 8. Rủi ro và cách xử lý

| Rủi ro | Mức độ | Cách xử lý |
|---|---|---|
| Footage shop quay xấu (tối, rung, ồn) | **Cao** | Hướng dẫn quay rõ ngay trong kịch bản, kiểm tra ngay khi quay, báo quay lại sớm. AI không cứu được footage hỏng |
| Nhận dạng giọng tiếng Việt sai (giọng địa phương, ồn) | Trung bình | Test kỹ ở giai đoạn 0. Đưa sẵn lời kịch bản cho AI làm "gợi ý", vì biết trước người ta sẽ nói gì nên sửa được nhiều lỗi. Cho shop sửa phụ đề |
| Video ra "đúng nhưng nhạt", chưa đủ trend | Trung bình | Đầu tư vào thư viện mẫu và người cập nhật trend. Đây là phần cần người, không chỉ cần code |
| Vi phạm bản quyền nhạc | **Cao** | Chỉ dùng kho nhạc có giấy phép, không bao giờ tự lấy nhạc trend |
| Chi phí vượt dự tính (render lại nhiều, cảnh AI) | Trung bình | Hạn mức theo gói, giới hạn số lần render lại, cảnh AI tính credit riêng |
| Render làm chậm chatbot | Trung bình | Worker tách riêng, có thể chạy máy khác hoặc trên cloud |
| API nền tảng (TikTok, YouTube) chưa duyệt hoặc giới hạn | Trung bình | Luôn có nút tải về để đăng tay. Bắt đầu với Facebook Reels |
| Phụ thuộc nhiều nhà cung cấp ngoài | Thấp–TB | Bản dựng là định dạng của mình. Mỗi dịch vụ ngoài bọc qua một lớp riêng để đổi được |
| AI bịa thông tin sản phẩm | Trung bình | Kịch bản chỉ dùng dữ liệu trong kho tri thức. AI tự kiểm tra. Shop duyệt cuối |

---

## 9. Những việc cần chốt

1. **Loại video ưu tiên đầu tiên:** có người nói trước camera, chỉ quay sản phẩm (không lộ mặt), hay cả hai? Câu trả lời quyết định 2 mẫu đầu tiên ở giai đoạn 3.
2. **Ai là người dùng chính:** chủ shop tự quay bằng điện thoại, hay shop có nhân viên làm content? Câu trả lời ảnh hưởng đến độ "dễ dùng" của trang quay và phần chỉnh sửa.
3. **Cách bán:** gói video riêng, hay gộp vào gói Halocom hiện tại?
4. **Đội ngũ:** công ty trên 3 người thì cần tính phí giấy phép Remotion. Có người theo dõi trend để cập nhật mẫu không?
5. **Mức chất lượng "đủ tốt" để ra mắt:** đặt ra 3–5 video mẫu làm thước đo, video do hệ thống làm phải đạt cỡ đó mới cho shop dùng.

---

## 10. Nguồn tham khảo

- AutoClip: https://github.com/zhouxiaoka/autoclip
- Higgsfield: https://higgsfield.ai/, API: https://open.higgsfield.ai/, tài liệu: https://docs.higgsfield.ai/, bảng giá: https://higgsfield.ai/pricing
- ElevenLabs Speech to Text: https://elevenlabs.io/speech-to-text/vietnamese, bảng giá API: https://elevenlabs.io/pricing/api
- Deepgram tiếng Việt: https://deepgram.com/product/speech-to-text/vietnamese
- Nghiên cứu ASR tiếng Việt 2026: https://arxiv.org/html/2603.14779v1
- Gemini hiểu video: https://ai.google.dev/gemini-api/docs/video-understanding, bảng giá: https://ai.google.dev/gemini-api/docs/pricing
- Remotion giấy phép: https://www.remotion.dev/docs/license/pricing, chi phí Lambda: https://remotion.dev/docs/lambda/cost-example
- Shotstack bảng giá: https://www.shotstack.io/pricing, so sánh Creatomate: https://www.wireflow.ai/blog/creatomate-pricing
- So sánh API dựng video: https://wavespeed.ai/blog/ai-comparisons/video-editing-api/
- So sánh Opus Clip, Descript, Submagic, Captions: https://www.forasoft.com/learn/ai-for-video-engineering/articles-ai/opus-clip-descript-submagic-captions-ai-video-editor-tools-2026
- Facebook Reels Publishing API: https://developers.facebook.com/docs/video-api/guides/reels-publishing
- Epidemic Sound API: https://www.epidemicsound.com/business/developers/
- Thông số video mạng xã hội: https://sproutsocial.com/insights/social-media-video-specs-guide/
- Cloudflare R2 bảng giá: https://developers.cloudflare.com/r2/pricing/
- Giá Claude: bảng giá Anthropic tháng 11/2026 (Opus 5.5: 4/20 USD, Sonnet 5.5: 2/10 USD cho mỗi triệu token vào/ra)

---

## 11. Đã triển khai: lịch nội dung, AI lên kịch bản và nhắc lịch

### 11.1. Shop dùng thế nào

1. Vào **Lịch nội dung**, nhắn cho trợ lý như nhờ người làm content: "Tuần sau làm 3 video giới thiệu son Mộc Lan, đăng TikTok và Facebook, gom quay một buổi".
2. AI tạo 3 video trong lịch. Mỗi video có:
   - giờ quay và giờ đăng;
   - kịch bản đủ phần: hook 3 giây đầu, từng cảnh (lời thoại, camera quay gì, bao nhiêu giây, mẹo quay bằng điện thoại), lời kêu gọi, caption, hashtag, nhạc nền, đồ cần chuẩn bị.
3. Bấm vào video để sửa tay bất cứ chỗ nào, hoặc bấm "Nhờ AI viết lại" kèm yêu cầu ("ngắn còn 30 giây", "hook gây tò mò hơn").
4. Đến giờ, mỗi người trong shop được nhắc ở nơi họ chọn, ngay trên tin nhắc có nút bấm "Đã quay xong", "1 giờ nữa", "Dời sang mai".

Lịch có hai kiểu xem: theo tháng (máy tính) và danh sách theo ngày (mặc định trên điện thoại). Trên điện thoại, lịch và trợ lý AI là hai tab.

### 11.2. Vì sao thiết kế nhắc lịch như vậy

| Kênh | Ưu | Nhược | Cách xử lý |
|---|---|---|---|
| Trong app | Luôn có, không phụ thuộc ai | Phải mở app mới thấy | Thêm thông báo trình duyệt |
| Messenger | Người Việt dùng nhiều nhất | Facebook chỉ cho nhắn trong 24 giờ sau tin cuối người nhận gửi. Từ 27/4/2026 các thẻ cho phép nhắn ngoài 24 giờ (ACCOUNT_UPDATE, CONFIRMED_EVENT_UPDATE…) đã bị bỏ | Mỗi tin nhắc có nút bấm nhanh, bấm là mở lại 24 giờ. Sắp hết 24 giờ mà còn lịch thì hỏi trước một lần. Hết hẳn thì hệ thống ghi rõ lý do và vẫn nhắc ở kênh khác |
| Telegram | Miễn phí, không giới hạn thời gian, có nút bấm | Ít người Việt dùng hơn | Khuyên dùng làm kênh chính cho người chịu cài |
| Email | Ai cũng có | Dễ bị bỏ qua, vào Spam | Kênh dự phòng |
| Zalo OA / SMS | Người Việt đọc nhiều nhất | Zalo: API chỉ mở từ gói trả phí, tin tư vấn qua API chỉ trong 7 ngày, tin chủ động (ZBS Template) tính phí từng tin và phải duyệt mẫu. SMS: phải đăng ký brandname | Chưa làm. Phần gửi đã tách thành từng kênh nên thêm kênh mới chỉ cần thêm một hàm gửi |

Những điểm giúp nhắc lịch "đúng và không phiền":

- **Gộp tin:** ba video quay cùng một buổi chỉ thành một tin "Buổi quay 3 video".
- **Không nhắc trùng:** mỗi lời nhắc gắn với đúng giờ quay/đăng. Sửa ghi chú hay kịch bản không làm nhắc lại. Đổi giờ thì có lời nhắc mới, lời nhắc cũ tự huỷ.
- **Đánh dấu xong thì thôi nhắc:** bấm "Đã quay xong" thì không nhắc giờ quay nữa, nhưng vẫn nhắc giờ đăng.
- **Không gửi tin lỗi thời:** máy chủ tắt rồi bật lại sau giờ quay hơn 1 giờ thì bỏ lời nhắc đó, không gửi muộn.
- **Tin tóm tắt buổi sáng:** chỉ gửi vào ngày có việc, đúng giờ mỗi người chọn, không gửi bù vào buổi tối.
- **Ghi lại kết quả từng kênh:** mỗi lời nhắc lưu kênh nào gửi được, kênh nào lỗi và vì sao. Thông tin này hiện ngay trong thẻ video.

### 11.3. Đã kiểm thử

Bộ kiểm thử đầu cuối chạy trên một stack riêng, với server giả đóng vai Facebook, Telegram và Resend. Kết quả: 49/49 bước nhắc lịch và 13/13 bước AI lên lịch đạt. Các bước gồm:
- nối ba kênh;
- tin nhắc tới đúng giờ, gộp đúng;
- nút bấm hoạt động (xong, nhắc lại sau 1 giờ, dời sang mai);
- xử lý cửa sổ 24 giờ của Messenger;
- tin tóm tắt buổi sáng và lời hỏi gia hạn;
- shop này không đọc, sửa, xoá được lịch của shop khác;
- webhook giả chữ ký bị từ chối.

### 11.4. Tài nguyên và chi phí của phần này

- **Máy chủ:** gần như không tốn thêm. Vòng nhắc lịch chạy 20 giây một lần, mỗi lần vài câu SQL. Bản build debug của app khi chạy thử dùng khoảng 60 MB RAM, CPU lúc rảnh khoảng 0%.
- **AI** (đo thật, model `claude-sonnet-5-5`): lên lịch 3 video kèm kịch bản đầy đủ khoảng 0,05–0,10 USD và 45 giây; viết lại một kịch bản khoảng 0,02 USD và 10–20 giây. Phần kiến thức shop được cache nên các lượt sau rẻ hơn. Hạn mức mặc định 300 lượt mỗi shop mỗi tháng, tức chi phí tối đa khoảng 10–30 USD mỗi shop mỗi tháng nếu dùng hết. Thực tế thường thấp hơn nhiều.
- **Gửi nhắc:** Messenger và Telegram miễn phí. Email qua Resend: gói miễn phí 3.000 email/tháng nhưng tối đa 100/ngày, đủ cho giai đoạn thử; nhiều shop thì gói Pro 20 USD/tháng cho 50.000 email.
- **Cài đặt:** từ bản này, admin nhập key (Claude, Facebook App, Trang nhắc lịch, Telegram, Resend) và chọn model ngay trong mục **Quản trị → Cài đặt hệ thống**. Không phải sửa `.env` hay khởi động lại. Mỗi kênh có nút "Kiểm tra" gọi thử dịch vụ thật.

---

## 12. Đã đo thật: phần tự dựng video tốn bao nhiêu

Đã dựng một bộ đo riêng (`video-lab/`) chạy toàn bộ quy trình trên footage giả lập: 14 take, 4,3 phút, 1080x1920, có take nói vấp. Quy trình gồm chuẩn hóa, nghe giọng nói, lấy khung hình, cho Claude chấm take và lên bản dựng, render nháp, cho Claude tự kiểm tra, rồi render bản cuối. Báo cáo đầy đủ ở [video-lab/REPORT.md](video-lab/REPORT.md). Video mẫu ở `video-lab/results/20261204-080726/sample-final.mp4`.

### 12.1. Con số chính

| Việc | Tài nguyên mỗi video (5 phút footage) | Tiền |
|---|---|---:|
| Chuẩn hóa + lấy khung hình (ffmpeg) | khoảng 645 CPU-giây, RAM 0,7 GB | khoảng 0,006 USD |
| Nghe giọng nói, tự chạy Whisper turbo + VAD (CPU) | khoảng 540 CPU-giây, RAM 2,1 GB, tỉ lệ sai từ 5,8% | khoảng 0,005 USD |
| Nghe giọng nói, thuê ElevenLabs Scribe | | khoảng 0,017 USD |
| Render nháp + cuối (ffmpeg) | khoảng 255 CPU-giây, RAM 1,8 GB | khoảng 0,002 USD |
| Render bằng Shotstack (thuê ngoài, trả theo lượt) | | khoảng 0,41 USD |
| Render bằng Remotion tự chạy | khoảng 1.500 CPU-giây, **RAM 11 GB** | khoảng 0,013 USD |
| Claude (kịch bản, chấm take, bản dựng, 2 vòng kiểm tra) | Opus cho mọi bước / kết hợp model | 0,76 / **khoảng 0,32 USD** |

- **Tổng mỗi video:** khoảng **0,37–0,39 USD** nếu chia model hợp lý, khoảng 0,8 USD nếu dùng Opus cho mọi bước. Claude chiếm gần hết chi phí, máy chủ gần như không đáng kể.
- **Chất lượng bản cuối:** đạt cả 7 tiêu chí kỹ thuật (1080x1920, 30 khung/giây, H.264, 8 Mbps, -14 LUFS).
- **Bản dựng Claude viết** chọn đúng take sạch ở cả 7 cảnh và sửa đúng phụ đề theo kịch bản.
- **Vòng tự kiểm tra bắt được một lỗi thật** của code dựng (phụ đề tràn 0,2 giây sang cảnh sau).
- **Thời gian chờ:** khoảng 8 phút mỗi video trên 8 vCPU. Chạy song song các bước có thể rút còn 5–6 phút.

### 12.2. Thuê API hay tự chạy trên server

- **Bắt buộc có một máy worker,** vì chuẩn hóa và lấy khung hình không có API làm thay. Một máy 8 vCPU (Hetzner CCX33 khoảng 127 USD/tháng, hoặc Viettel IDC 8 vCPU khoảng 94 USD/tháng) làm được **khoảng 10.000 video/tháng**, kể cả tự chạy Whisper. Nên trừ hao 20–40% vì vCPU cloud chậm hơn máy đo.
- **Render: tự chạy ffmpeg trên chính máy đó.** Shotstack đắt gấp khoảng 190 lần và hòa vốn với một máy riêng chỉ từ khoảng 310 video/tháng. Remotion chưa cần cho bản đầu, vì mọi hiệu ứng của 2 mẫu đầu tiên làm được bằng ffmpeg.
- **Nghe giọng nói:** tự chạy và thuê ngoài chênh nhau chưa tới 1,5 cent mỗi video. Hãy chọn theo độ chính xác trên footage thật (giai đoạn 0). GPU chưa cần.
- **Claude:** Haiku hoặc Sonnet chấm khung hình (đây là bước đắt nhất nếu dùng Opus), Opus lên bản dựng, Sonnet viết kịch bản và tự kiểm tra.

**Tiền mỗi tháng** (phương án tự chạy, kết hợp model, gồm tiền máy):

| Quy mô | 100 video | 1.000 video | 6.000 video |
|---|---:|---:|---:|
| Tổng | khoảng 163 USD | khoảng 479 USD | khoảng 2.235 USD |

### 12.3. Kế hoạch làm phần tự dựng (giai đoạn 2 và 3)

Kết quả đo xác nhận hướng đi ở mục 4. Các bước tiếp theo:

1. **Giai đoạn 0 rút gọn, khoảng 1 tuần:** chạy chính bộ đo `video-lab` trên 3–5 bộ footage thật của shop (giọng thật, quay 4K HEVC). Mục đích:
   - đo lại thời gian chuẩn hóa (ước tốn gấp 3–5 lần CPU);
   - so tỉ lệ sai từ của Whisper và Scribe trên giọng thật.
2. **Trang quay và upload, khoảng 2–3 tuần:**
   - nút "Quay theo kịch bản" trong từng video của lịch;
   - quay hoặc tải từng cảnh, upload chia nhỏ lên R2.
3. **Video worker, khoảng 4–6 tuần:**
   - một service riêng trên máy 8 vCPU, đọc hàng đợi `jobs` trong Postgres;
   - code lấy từ `video-lab/bench.py` (đã chạy được trọn quy trình);
   - kết quả gắn vào video trong lịch, trạng thái chuyển sang "Đã dựng", và nhắc người dùng qua đúng kênh nhắc lịch đã làm.
4. **Màn xem và chỉnh nhẹ, khoảng 2 tuần:** xem bản nháp, sửa phụ đề, đổi take, rồi bấm "Xuất bản cuối".

**Chi phí khởi đầu:** một máy worker khoảng 95–130 USD/tháng, R2 vài USD/tháng, và Claude khoảng 0,3–0,4 USD mỗi video.

**Những điều đo này chưa chắc:**
- footage thật (4K, giọng địa phương, tiếng ồn ngoài đường);
- độ chính xác của Scribe;
- điểm chất lượng hình (VMAF) giữa các preset.

---

## 13. Đã triển khai: tự dựng video (4/12/2026)

Giai đoạn 2 (trang quay và upload) và giai đoạn 3 (tự dựng) đã chạy trên bản live. Hướng dẫn dùng ở mục 10 của [HUONG-DAN.md](HUONG-DAN.md). Kỹ thuật ở [video-worker/README.md](video-worker/README.md).

**Đo trên web app thật** (14 take, 389 MB, 7 cảnh, footage giả lập; máy 8 vCPU, worker giới hạn 6 CPU):

| Việc | Thời gian | AI | Máy chủ |
|---|---:|---:|---:|
| Dựng từ đầu (nghe, xem, AI dựng, nháp, AI kiểm tra và sửa 1 vòng, xuất) | 6 phút 11 giây, 1.205 CPU-giây | 0,28 USD | 0,010 USD |
| Nhờ AI sửa bằng lời | 1 phút | 0,10 USD | 0,002 USD |
| Tự sửa chữ rồi xuất lại (không gọi AI) | 15–45 giây | 0 | khoảng 0,001 USD |

- **Kết quả:** video 58 giây, 1080×1920, 30 khung/giây, H.264 High 8,2 Mbps, -14,0 LUFS, đỉnh -1,5 dBFS. Đạt đủ tiêu chí kỹ thuật.
- **AI chọn đúng 7 take sạch** và cắt bỏ khoảng lặng ở giữa câu.
- **AI sửa đúng yêu cầu:** đổi chữ mở đầu và bỏ cảnh nói về giá.
- **Rẻ hơn ước tính ở mục 12** (0,32 USD) nhờ chia model: Haiku xem hình, Opus dựng, Sonnet kiểm tra.

**Những điều còn chưa chắc:**
- Chưa thử với footage điện thoại thật (4K HEVC, HDR của iPhone, giọng địa phương, tiếng ồn ngoài đường).
- Nhạc nền có sẵn mới chỉ là hai bản tự tạo bằng code, chưa có thư viện nhạc bản quyền.
- Chưa đăng tự động lên TikTok, Facebook hay YouTube: shop tải file về rồi tự đăng.
